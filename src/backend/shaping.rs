//! 每个程序、方向独立的令牌桶与 FIFO。规则和队列在同一把锁内切换，发包在锁外完成。

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windivert::prelude::{NetworkLayer, WinDivertPacket};

use super::flows::TcpPacketMeta;
use super::inspect::PacketInspect;
use super::quota::EffectiveControl;

/// 每个方向同时限制包数和字节数，避免大量小包或大包拖垮内存。
const MAX_QUEUE_PKTS: usize = 256;
const MAX_QUEUE_BYTES: usize = 1024 * 1024;

pub(super) struct Captured<'a> {
    pub packet: WinDivertPacket<'a, NetworkLayer>,
    pub exe: Option<Arc<str>>,
    pub pid: u32,
    pub flow_tuple: Option<(u8, SocketAddr, SocketAddr)>,
    pub tcp_meta: Option<TcpPacketMeta>,
    pub inspect: Option<PacketInspect>,
}

impl Captured<'_> {
    fn into_owned(self) -> Captured<'static> {
        Captured {
            packet: self.packet.into_owned(),
            exe: self.exe,
            pid: self.pid,
            flow_tuple: self.flow_tuple,
            tcp_meta: self.tcp_meta,
            inspect: self.inspect,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Direction {
    Down,
    Up,
}

impl Direction {
    fn limit(self, control: Option<&EffectiveControl>) -> Option<u64> {
        let control = control?;
        if control.blocked {
            return Some(0);
        }
        match self {
            Self::Down => control.down_limit,
            Self::Up => control.up_limit,
        }
    }
}

#[derive(Default)]
pub(super) struct Shaper {
    controls: HashMap<String, EffectiveControl>,
    buckets: HashMap<(Arc<str>, Direction), Bucket>,
}

impl Shaper {
    pub fn replace_controls(&mut self, controls: HashMap<String, EffectiveControl>) -> bool {
        if self.controls == controls {
            return false;
        }
        let now = Instant::now();
        self.buckets.retain(|(exe, direction), bucket| {
            match direction.limit(controls.get(exe.as_ref())) {
                Some(0) => false,
                // 撤销限速时保留待发包，唤醒发送线程按原顺序放行。
                None => !bucket.queue.is_empty() || bucket.sending,
                Some(rate) => {
                    bucket.tokens.set_rate(rate, now);
                    true
                }
            }
        });
        self.controls = controls;
        true
    }

    pub fn active(&self) -> bool {
        !self.controls.is_empty() || !self.buckets.is_empty()
    }

    /// 仅排队时复制数据。返回可立即发送的包以及是否需要唤醒休眠的发送线程。
    pub fn schedule<'a>(
        &mut self,
        captured: Captured<'a>,
        now: Instant,
    ) -> (Option<Captured<'a>>, bool) {
        let Some(exe) = &captured.exe else {
            return (Some(captured), false);
        };
        let direction = if captured.packet.address.outbound() {
            Direction::Up
        } else {
            Direction::Down
        };
        let key = (exe.clone(), direction);
        let bucket = match direction.limit(self.controls.get(exe.as_ref())) {
            Some(0) => return (None, false),
            Some(rate) => self
                .buckets
                .entry(key)
                .or_insert_with(|| Bucket::new(rate, now)),
            None => match self.buckets.get_mut(&key) {
                Some(bucket) => bucket,
                None => return (Some(captured), false),
            },
        };
        let len = captured.packet.data.len();
        let idle = bucket.queue.is_empty() && !bucket.sending;
        if idle && bucket.tokens.take(len, now).is_ok() {
            return (Some(captured), false);
        }
        if bucket.queue.len() >= MAX_QUEUE_PKTS || bucket.bytes + len > MAX_QUEUE_BYTES {
            return (None, false);
        }
        bucket.bytes += len;
        bucket.queue.push_back(captured.into_owned());
        (None, idle)
    }

    /// 仅由单个发送线程调用。上个批次已经发送完毕，再决定哪个队首最早可以放行。
    pub fn drain(
        &mut self,
        now: Instant,
        paused: bool,
        ready: &mut Vec<Captured<'static>>,
    ) -> Option<Duration> {
        let mut next = None;
        self.buckets.retain(|(exe, direction), bucket| {
            let limit = direction.limit(self.controls.get(exe.as_ref()));
            bucket.sending = false;
            while let Some(front) = bucket.queue.front() {
                let len = front.packet.data.len();
                if !paused
                    && limit.is_some()
                    && let Err(wait) = bucket.tokens.take(len, now)
                {
                    next = Some(next.map_or(wait, |previous: Duration| previous.min(wait)));
                    break;
                }
                if let Some(packet) = bucket.queue.pop_front() {
                    bucket.bytes -= len;
                    bucket.sending = true;
                    ready.push(packet);
                }
            }
            limit.is_some() || bucket.sending
        });
        next
    }
}

struct Bucket {
    tokens: TokenBucket,
    queue: VecDeque<Captured<'static>>,
    bytes: usize,
    sending: bool,
}

impl Bucket {
    fn new(rate: u64, now: Instant) -> Self {
        Self {
            tokens: TokenBucket::new(rate, now),
            queue: VecDeque::new(),
            bytes: 0,
            sending: false,
        }
    }
}

/// 允许一秒突发。当单包超过容量，满桶时允许发送并保留欠额，后续必须补足。
struct TokenBucket {
    rate: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    fn new(rate: u64, now: Instant) -> Self {
        debug_assert!(rate > 0);
        Self {
            rate: rate as f64,
            tokens: rate as f64,
            last: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last);
        if !elapsed.is_zero() {
            self.tokens = (self.tokens + elapsed.as_secs_f64() * self.rate).min(self.rate);
            self.last = now;
        }
    }

    fn set_rate(&mut self, rate: u64, now: Instant) {
        self.refill(now);
        self.rate = rate as f64;
        self.tokens = self.tokens.min(self.rate);
    }

    fn take(&mut self, bytes: usize, now: Instant) -> Result<(), Duration> {
        self.refill(now);
        let need = (bytes as f64).min(self.rate);
        if self.tokens < need {
            let wait = Duration::from_secs_f64((need - self.tokens) / self.rate);
            return Err(wait.max(Duration::from_nanos(1)));
        }
        self.tokens -= bytes as f64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(id: u32, size: usize) -> Captured<'static> {
        // 仅在内存中测试排队和字节核算，永不传给驱动。
        Captured {
            packet: unsafe { WinDivertPacket::<NetworkLayer>::new(vec![0; size]) },
            exe: Some("app".into()),
            pid: id,
            flow_tuple: None,
            tcp_meta: None,
            inspect: None,
        }
    }

    fn limited(rate: u64) -> Shaper {
        let mut shaper = Shaper::default();
        shaper.replace_controls(HashMap::from([(
            "app".into(),
            EffectiveControl {
                down_limit: Some(rate),
                ..Default::default()
            },
        )]));
        shaper
    }

    #[test]
    fn token_bucket_refills_and_caps_correctly() {
        let t = Instant::now();
        let mut tb = TokenBucket::new(1000, t);
        assert_eq!(tb.take(600, t), Ok(()));
        assert_eq!(tb.take(500, t), Err(Duration::from_millis(100)));
        let half = t + Duration::from_millis(500);
        assert_eq!(tb.take(800, half), Ok(()));
        assert!(tb.take(200, half).is_err());
        assert_eq!(tb.take(1000, t + Duration::from_secs(10)), Ok(()));
        assert!(tb.take(1, t + Duration::from_secs(10)).is_err());
    }

    #[test]
    fn oversized_packets_pay_their_full_byte_cost() {
        let t = Instant::now();
        let mut tb = TokenBucket::new(100, t);
        assert!(tb.take(1500, t).is_ok());
        assert_eq!(tb.take(1500, t), Err(Duration::from_secs(15)));
        assert!(tb.take(1500, t + Duration::from_secs(14)).is_err());
        assert!(tb.take(1500, t + Duration::from_secs(15)).is_ok());
    }

    #[test]
    fn small_packets_never_jump_the_queue_even_while_sending() {
        let t = Instant::now();
        let mut shaper = limited(1000);
        assert!(shaper.schedule(packet(1, 900), t).0.is_some());
        assert!(shaper.schedule(packet(2, 800), t).1);
        assert!(shaper.schedule(packet(3, 50), t).0.is_none());
        let mut batch = Vec::new();
        assert_eq!(
            shaper.drain(t, false, &mut batch),
            Some(Duration::from_millis(700))
        );
        let later = t + Duration::from_secs(1);
        shaper.drain(later, false, &mut batch);
        assert!(shaper.schedule(packet(4, 50), later).0.is_none());
        shaper.drain(later, false, &mut batch);
        assert_eq!(batch.iter().map(|p| p.pid).collect::<Vec<_>>(), [2, 3, 4]);
    }

    #[test]
    fn policy_change_releases_or_discards_queued_packets() {
        for block in [false, true] {
            let t = Instant::now();
            let mut shaper = limited(100);
            shaper.schedule(packet(1, 100), t);
            shaper.schedule(packet(2, 100), t);
            let mut next = HashMap::new();
            if block {
                next.insert(
                    "app".into(),
                    EffectiveControl {
                        blocked: true,
                        ..Default::default()
                    },
                );
            }
            shaper.replace_controls(next);
            let mut batch = vec![];
            shaper.drain(t, false, &mut batch);
            assert_eq!(batch.len(), usize::from(!block));
            shaper.drain(t, false, &mut batch);
            assert_eq!(shaper.active(), block);
        }
    }

    #[test]
    fn queues_are_bounded_and_pause_releases_pending_packets() {
        for (size, expected) in [(1, MAX_QUEUE_PKTS), (65535, MAX_QUEUE_BYTES / 65535)] {
            let mut shaper = limited(1);
            let t = Instant::now();
            shaper.schedule(packet(0, size), t);
            for i in 1..=(expected + 1) {
                shaper.schedule(packet(i as u32, size), t);
            }
            let mut batch = vec![];
            assert!(shaper.drain(t, true, &mut batch).is_none());
            assert_eq!(batch.len(), expected);
            assert!(shaper.buckets.values().all(|b| b.bytes == 0));
        }
    }
}
