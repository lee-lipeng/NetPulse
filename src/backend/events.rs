//! 聚合线程与界面间的单生产者最新值通道，隐藏或卡顿时不堆积旧报表。

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

use crate::i18n::Tr;
use crate::types::{HistoryReport, Snapshot};

#[derive(Clone)]
pub struct UiEvents {
    pub snapshots: Receiver<Snapshot>,
    pub history: Receiver<HistoryReport>,
    pub errors: Receiver<(Tr, String)>,
}

pub(super) struct Publishers {
    pub snapshots: Latest<Snapshot>,
    pub history: Latest<HistoryReport>,
    pub errors: Latest<(Tr, String)>,
}

pub(super) fn channels() -> (Publishers, UiEvents) {
    let snapshots = Latest::new();
    let history = Latest::new();
    let errors = Latest::new();
    let events = UiEvents {
        snapshots: snapshots.rx.clone(),
        history: history.rx.clone(),
        errors: errors.rx.clone(),
    };
    (
        Publishers {
            snapshots,
            history,
            errors,
        },
        events,
    )
}

pub(super) struct Latest<T> {
    tx: Sender<T>,
    rx: Receiver<T>,
}

impl<T> Latest<T> {
    fn new() -> Self {
        let (tx, rx) = bounded(1);
        Self { tx, rx }
    }

    pub fn publish(&self, value: T) {
        if let Err(TrySendError::Full(value)) = self.tx.try_send(value) {
            // 只有该生产者会写入，期间消费者即便取走旧值，第二次写入也有空位。
            let _ = self.rx.try_recv();
            let _ = self.tx.try_send(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_consumer_observes_strictly_increasing_values_and_final_state() {
        let slot = Latest::new();
        let reader = slot.rx.clone();
        let writer = std::thread::spawn(move || {
            for generation in 1..=100_000 {
                slot.publish(generation);
            }
        });
        let mut latest = 0;
        for value in reader {
            assert!(value > latest);
            latest = value;
        }
        writer.join().unwrap();
        assert_eq!(latest, 100_000);
    }
}
