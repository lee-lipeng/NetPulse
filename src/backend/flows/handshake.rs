//! NETWORK 层可能先于 FLOW 事件到达。只暂存握手计数和连接元数据，不等待、不缓存报文。

use std::sync::Arc;
use std::time::Instant;

use super::{FlowEntry, FlowKey, FlowTable, SYSTEM_EXE, TcpPacketMeta, UNKNOWN_EXE};
use crate::backend::SAMPLE_INTERVAL as OWNER_WAIT;

// 突发建连超过容量时按原归属直接入账。
const MAX_PENDING: usize = 4096;

pub(super) struct PendingHandshake {
    started: Instant,
    initial_seq: u32,
    pub(super) entry: FlowEntry,
    system_pid: u32,
    system_down: u64,
    system_up: u64,
}

impl PendingHandshake {
    fn new(initial_seq: u32) -> Self {
        Self {
            started: Instant::now(),
            initial_seq,
            entry: FlowEntry::default(),
            system_pid: 0,
            system_down: 0,
            system_up: 0,
        }
    }

    pub(super) fn remember_fallback(&mut self, exe: &str, pid: u32, down: u64, up: u64) {
        if exe == SYSTEM_EXE {
            self.system_pid = pid;
            self.system_down = self.system_down.saturating_add(down);
            self.system_up = self.system_up.saturating_add(up);
        }
    }

    fn fallback(self, table: &mut FlowTable) {
        let down = self.entry.down_accum.saturating_sub(self.system_down);
        let up = self.entry.up_accum.saturating_sub(self.system_up);
        if down != 0 || up != 0 {
            table.credit_process(UNKNOWN_EXE, 0, down, up);
        }
        if self.system_down != 0 || self.system_up != 0 {
            table.credit_process(
                SYSTEM_EXE,
                self.system_pid,
                self.system_down,
                self.system_up,
            );
        }
    }
}

fn confirmed(pid: u32, path: &str) -> bool {
    pid != 0 && !matches!(path, "" | SYSTEM_EXE | UNKNOWN_EXE)
}

impl FlowTable {
    pub(super) fn confirmed_owner(&self, key: &FlowKey) -> Option<(u32, Arc<str>)> {
        let entry = self.flows.get(key)?;
        (entry.active_owner() && confirmed(entry.pid, &entry.exe_path))
            .then(|| (entry.pid, entry.exe_path.clone()))
    }

    pub(super) fn pending_handshake(
        &mut self,
        key: FlowKey,
        meta: TcpPacketMeta,
        outbound: bool,
    ) -> Option<&mut PendingHandshake> {
        let syn = outbound && meta.initial_syn();
        // 同序列号的 SYN 重传仍属于本次连接，五元组复用则先结清上次尝试。
        if self.handshakes.get(&key).is_some_and(|p| {
            (syn && p.initial_seq != meta.seq) || p.started.elapsed() >= OWNER_WAIT
        }) && let Some(previous) = self.handshakes.remove(&key)
        {
            previous.fallback(self);
        }
        if syn && self.handshakes.len() < MAX_PENDING {
            return Some(
                self.handshakes
                    .entry(key)
                    .or_insert_with(|| PendingHandshake::new(meta.seq)),
            );
        }
        self.handshakes.get_mut(&key)
    }

    pub(super) fn claim_handshake(
        &mut self,
        key: &FlowKey,
        pid: u32,
        exe: &str,
    ) -> Option<FlowEntry> {
        if !confirmed(pid, exe) {
            return None;
        }
        let pending = self.handshakes.remove(key)?;
        if pending.started.elapsed() >= OWNER_WAIT {
            pending.fallback(self);
            return None;
        }
        let entry = pending.entry;
        self.credit_process(exe, pid, entry.down_accum, entry.up_accum);
        Some(entry)
    }

    pub(super) fn flush_handshakes(&mut self, all: bool) {
        if self.handshakes.is_empty() {
            return;
        }
        let now = Instant::now();
        let expired = self
            .handshakes
            .extract_if(|_, pending| all || now.duration_since(pending.started) >= OWNER_WAIT)
            .map(|(_, pending)| pending)
            .collect::<Vec<_>>();
        for pending in expired {
            pending.fallback(self);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TCP_FLAG_ACK, TCP_FLAG_SYN};
    use super::*;
    use crate::backend::sockets::IPPROTO_TCP;
    use std::collections::HashMap;

    fn key(port: u16) -> FlowKey {
        FlowKey::new(
            IPPROTO_TCP,
            ([192, 0, 2, 1], port).into(),
            ([192, 0, 2, 2], 443).into(),
        )
    }

    fn packet(table: &mut FlowTable, k: FlowKey, flags: u8, seq: u32, down: u64, up: u64) {
        let system = flags & (TCP_FLAG_SYN | TCP_FLAG_ACK) != TCP_FLAG_SYN;
        table.record_packet(
            system.then_some(SYSTEM_EXE),
            if system { 4 } else { 0 },
            Some((k.protocol, k.local, k.remote)),
            1,
            down,
            up,
            Some(TcpPacketMeta {
                flags,
                seq,
                ack: 0,
                timestamp_qpc: seq as i64,
            }),
            None,
        );
    }

    fn claim(table: &mut FlowTable, k: FlowKey) {
        table.remember_pid(42, Some("client.exe".into()));
        table.insert_flow(k.protocol, k.local, k.remote, 42);
    }

    #[test]
    fn handshake_crossing_a_sample_reaches_the_final_owner_once() {
        let mut table = FlowTable::new();
        let k = key(40400);
        packet(&mut table, k, 0xc2, 100, 0, 52);
        table.remember_pid(4, Some(SYSTEM_EXE.into()));
        table.insert_flow(k.protocol, k.local, k.remote, 4);
        packet(&mut table, k, 0x12, 200, 52, 0);
        assert_eq!(table.adapter_accum[&1], (52, 52));
        assert!(table.ready_history_deltas().is_empty());
        assert!(table.snapshot(&HashMap::new()).deltas.is_empty());
        packet(&mut table, k, 0x10, 101, 0, 40);
        claim(&mut table, k);
        claim(&mut table, k);
        let view = table.snapshot(&HashMap::new());
        assert_eq!(view.session_totals["client.exe"], 144);
        assert_eq!(view.session_totals[SYSTEM_EXE], 0);
        assert_eq!(view.deltas.len(), 1);
        assert_eq!((view.deltas[0].2, view.deltas[0].3), (52, 92));
        assert_eq!(view.processes["client.exe"].children[0].session_up, 92);
        assert_eq!(
            (table.flows[&k].down_total, table.flows[&k].up_total),
            (52, 92)
        );
        assert!(table.flows[&k].handshake_rtt_ms.is_some());
        assert_eq!(table.last_adapter_rates[&1], (0, 40));
        assert!(table.take_history_deltas().is_empty());
    }

    #[test]
    fn owner_arrival_during_send_and_retransmits_keep_real_packet_lengths() {
        let mut table = FlowTable::new();
        let k = key(40401);
        packet(&mut table, k, 0x02, 700, 0, 60);
        packet(&mut table, k, 0x02, 700, 0, 60);
        claim(&mut table, k);
        packet(&mut table, k, 0x12, 750, 64, 0);
        packet(&mut table, k, 0x10, 701, 0, 44);
        let view = table.snapshot(&HashMap::new());
        assert_eq!(view.deltas.len(), 1);
        assert_eq!((view.deltas[0].2, view.deltas[0].3), (64, 164));
        assert_eq!(view.session_totals["client.exe"], 228);
        assert!(table.handshakes.is_empty());
    }

    #[test]
    fn timeout_reset_and_tuple_reuse_never_transfer_old_bytes() {
        let mut table = FlowTable::new();
        let k = key(40402);
        packet(&mut table, k, 0x02, 1, 0, 52);
        packet(&mut table, k, 0x12, 2, 52, 0);
        table.handshakes.get_mut(&k).unwrap().started -= OWNER_WAIT;
        let expired = table.snapshot(&HashMap::new());
        assert_eq!(expired.session_totals[SYSTEM_EXE], 52);
        assert_eq!(expired.session_totals[UNKNOWN_EXE], 52);
        packet(&mut table, k, 0x02, 3, 0, 56);
        packet(&mut table, k, 0x02, 4, 0, 60);
        claim(&mut table, k);
        let view = table.snapshot(&HashMap::new());
        assert_eq!(view.session_totals["client.exe"], 60);
        assert_eq!(view.session_totals[UNKNOWN_EXE], 108);
        let other = key(40403);
        packet(&mut table, other, 0x02, 5, 0, 72);
        assert_eq!(table.reset_session()[0].3, 72);
        claim(&mut table, other);
        let view = table.snapshot(&HashMap::new());
        assert_eq!(view.session_totals["client.exe"], 0);
        assert!(view.deltas.is_empty());
    }

    #[test]
    fn opening_connection_does_not_inherit_another_process_on_the_same_port() {
        let mut table = FlowTable::new();
        let old = key(40404);
        let new = FlowKey::new(IPPROTO_TCP, old.local, ([192, 0, 2, 3], 443).into());
        table.remember_pid(12, Some("previous.exe".into()));
        table.insert_flow(old.protocol, old.local, old.remote, 12);
        table.remove_owned_flow(old.protocol, old.local, old.remote, 12);
        assert!(table.packet_owner(new, true).is_none());
        packet(&mut table, new, 0x02, 10, 0, 60);
        assert!(table.packet_owner(new, false).is_none());
        packet(&mut table, new, 0x12, 20, 60, 0);
        claim(&mut table, new);
        assert_eq!(table.packet_owner(new, false).unwrap().0, 42);
        let view = table.snapshot(&HashMap::new());
        assert_eq!(view.session_totals["previous.exe"], 0);
        assert_eq!(view.session_totals["client.exe"], 120);
    }

    #[test]
    fn capacity_and_shutdown_checkpoint_conserve_every_byte() {
        let mut table = FlowTable::new();
        for port in 1..=MAX_PENDING as u16 + 1 {
            packet(&mut table, key(port), 0x02, 10, 0, 52);
        }
        assert_eq!(table.handshakes.len(), MAX_PENDING);
        let deltas = table.take_history_deltas();
        assert_eq!(deltas.len(), 1);
        assert_eq!(deltas[0].3, (MAX_PENDING as u64 + 1) * 52);
        assert!(table.handshakes.is_empty());
        assert!(table.take_history_deltas().is_empty());
    }
}
