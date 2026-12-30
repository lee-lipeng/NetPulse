//! 聚合线程独占的流量账本。采样时确定分钟与自然日，提交成功后才移除内存增量。

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Local, NaiveDate};

use crate::storage::db::TrafficDb;
use crate::types::QuotaPeriod;

struct Minute {
    sampled_at: DateTime<Local>,
    apps: HashMap<String, Usage>,
}

#[derive(Default)]
struct Usage {
    name: String,
    down: u64,
    up: u64,
}

pub(super) struct TrafficLedger {
    pending: BTreeMap<i64, Minute>,
    day: NaiveDate,
    pub daily: HashMap<String, u64>,
    pub weekly: HashMap<String, u64>,
    pub monthly: HashMap<String, u64>,
}

impl TrafficLedger {
    pub fn load(db: &TrafficDb, now: DateTime<Local>) -> anyhow::Result<Self> {
        Ok(Self {
            pending: BTreeMap::new(),
            day: now.date_naive(),
            daily: db.query_quota_baselines(QuotaPeriod::Daily, now)?,
            weekly: db.query_quota_baselines(QuotaPeriod::Weekly, now)?,
            monthly: db.query_quota_baselines(QuotaPeriod::Monthly, now)?,
        })
    }

    /// 跨日时重新读取已提交记录，再叠加仍未提交的分钟，避免漏算或重复计入滚动配额。
    pub fn refresh_day(&mut self, db: &TrafficDb, now: DateTime<Local>) -> anyhow::Result<()> {
        if self.day == now.date_naive() {
            return Ok(());
        }
        let mut next = Self::load(db, now)?;
        for minute in self.pending.values() {
            let date = minute.sampled_at.date_naive();
            if date > next.day {
                continue;
            }
            for (period, totals) in [
                (QuotaPeriod::Daily, &mut next.daily),
                (QuotaPeriod::Weekly, &mut next.weekly),
                (QuotaPeriod::Monthly, &mut next.monthly),
            ] {
                if period
                    .start_date(next.day)
                    .is_some_and(|start| date >= start)
                {
                    for (exe, usage) in &minute.apps {
                        add_bytes(totals, exe, usage.down.saturating_add(usage.up));
                    }
                }
            }
        }
        next.pending = std::mem::take(&mut self.pending);
        *self = next;
        Ok(())
    }

    pub fn record(&mut self, now: DateTime<Local>, deltas: Vec<(String, String, u64, u64)>) {
        if deltas.is_empty() {
            return;
        }
        let minute = self
            .pending
            .entry(now.timestamp().div_euclid(60))
            .or_insert_with(|| Minute {
                sampled_at: now,
                apps: HashMap::new(),
            });
        for (exe, name, down, up) in deltas {
            let bytes = down.saturating_add(up);
            add_bytes(&mut self.daily, &exe, bytes);
            add_bytes(&mut self.weekly, &exe, bytes);
            add_bytes(&mut self.monthly, &exe, bytes);
            let usage = minute.apps.entry(exe).or_default();
            usage.name = name;
            usage.down = usage.down.saturating_add(down);
            usage.up = usage.up.saturating_add(up);
        }
    }

    pub fn flush(&mut self, db: &mut TrafficDb) -> anyhow::Result<()> {
        while let Some(entry) = self.pending.first_entry() {
            let minute = entry.get();
            let rows = minute
                .apps
                .iter()
                .map(|(exe, usage)| (exe.as_str(), usage.name.as_str(), usage.down, usage.up));
            db.record_deltas(minute.sampled_at, rows)?;
            entry.remove();
        }
        Ok(())
    }

    pub fn clear(&mut self, db: &mut TrafficDb) -> anyhow::Result<()> {
        db.clear_history()?;
        self.pending.clear();
        self.daily.clear();
        self.weekly.clear();
        self.monthly.clear();
        Ok(())
    }
}

fn add_bytes(totals: &mut HashMap<String, u64>, exe: &str, bytes: u64) {
    if let Some(total) = totals.get_mut(exe) {
        *total = total.saturating_add(bytes);
    } else {
        totals.insert(exe.into(), bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HistoryRange;
    use chrono::{Duration, TimeZone};

    fn sample(bytes: u64) -> Vec<(String, String, u64, u64)> {
        vec![("app".into(), "App".into(), bytes, 1)]
    }

    #[test]
    fn midnight_and_delayed_flush_preserve_minute_day_and_quotas() {
        let mut db = TrafficDb::open_in_memory().unwrap();
        let before = Local.with_ymd_and_hms(2025, 1, 31, 23, 59, 58).unwrap();
        let after = before + Duration::seconds(3);
        db.record_deltas(before - Duration::days(6), [("app", "App", 100, 0)])
            .unwrap();
        let mut ledger = TrafficLedger::load(&db, before).unwrap();
        ledger.record(before, sample(10));
        ledger.record(before, sample(11));
        assert_eq!(ledger.weekly["app"], 123);
        ledger.refresh_day(&db, after).unwrap();
        ledger.record(after, sample(20));
        assert_eq!(ledger.daily["app"], 21);
        assert_eq!(ledger.weekly["app"], 44);
        assert_eq!(ledger.monthly["app"], 144);
        ledger.flush(&mut db).unwrap();
        ledger.flush(&mut db).unwrap();
        let hour = db.query_history(HistoryRange::LastHour, after).unwrap();
        assert_eq!(hour.buckets[58].down_bytes, 21);
        assert_eq!(hour.buckets[59].down_bytes, 20);
        assert_eq!(hour.total_up, 3);
        let restored = TrafficLedger::load(&db, after).unwrap();
        assert_eq!(restored.daily, ledger.daily);
        assert_eq!(restored.weekly, ledger.weekly);
        assert_eq!(restored.monthly, ledger.monthly);
    }

    #[test]
    fn partial_flush_keeps_only_uncommitted_minutes_for_retry() {
        let now = Local::now();
        let mut db = TrafficDb::open_in_memory().unwrap();
        let mut ledger = TrafficLedger::load(&db, now).unwrap();
        ledger.record(now - Duration::minutes(1), sample(5));
        ledger.record(now, sample(9));
        db.execute_test_sql(
            "CREATE TRIGGER fail_write BEFORE INSERT ON traffic_hourly WHEN NEW.down_bytes = 9
             BEGIN SELECT RAISE(ABORT, 'write error'); END;",
        )
        .unwrap();
        assert!(ledger.flush(&mut db).is_err());
        assert_eq!(ledger.pending.len(), 1);
        assert_eq!(
            db.query_history(HistoryRange::LastHour, now)
                .unwrap()
                .total_down,
            5
        );
        db.execute_test_sql("DROP TRIGGER fail_write").unwrap();
        ledger.record(now, sample(1));
        ledger.flush(&mut db).unwrap();
        assert_eq!(
            db.query_history(HistoryRange::AllTime, now)
                .unwrap()
                .total_bytes(),
            18
        );
        assert_eq!(
            db.query_history(HistoryRange::LastHour, now)
                .unwrap()
                .total_bytes(),
            18
        );
    }

    #[test]
    fn failed_clear_keeps_all_tables_and_pending_usage() {
        let now = Local::now();
        let mut db = TrafficDb::open_in_memory().unwrap();
        let mut ledger = TrafficLedger::load(&db, now).unwrap();
        ledger.record(now, sample(5));
        ledger.flush(&mut db).unwrap();
        ledger.record(now, sample(8));
        db.execute_test_sql(
            "CREATE TRIGGER fail_clear BEFORE DELETE ON traffic_daily
             BEGIN SELECT RAISE(ABORT, 'delete error'); END;",
        )
        .unwrap();
        assert!(ledger.clear(&mut db).is_err());
        assert_eq!(ledger.daily["app"], 15);
        for range in [
            HistoryRange::LastHour,
            HistoryRange::Today,
            HistoryRange::AllTime,
        ] {
            assert_eq!(db.query_history(range, now).unwrap().total_bytes(), 6);
        }
        db.execute_test_sql("DROP TRIGGER fail_clear").unwrap();
        ledger.clear(&mut db).unwrap();
        ledger.flush(&mut db).unwrap();
        assert!(ledger.daily.is_empty());
        assert!(
            db.query_history(HistoryRange::AllTime, now)
                .unwrap()
                .apps
                .is_empty()
        );
    }
}
