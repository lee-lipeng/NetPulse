//! SQLite 持久化引擎（WAL 模式）：
//! - 三层流量聚合表：分钟级（近 48h）、小时级（近 90d）、天级（长期）
//! - 支持近 1 小时、今日、近 7 天、近 30 天、全部历史五种分析视图
//! - 规则表与用户设置表持久化

use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use chrono::{DateTime, Duration as ChronoDuration, Local, NaiveDate, NaiveTime, TimeZone};
use rusqlite::{Connection, params};

use crate::types::{
    AppRule, AppSettings, HistoryAppRow, HistoryBucket, HistoryRange, HistoryReport, QuotaPeriod,
};

const SETTINGS_KEY: &str = "app_settings";
const SECONDS_PER_HOUR: i64 = 3600;
const MINUTE_RETENTION: ChronoDuration = ChronoDuration::hours(48);
const HOURLY_RETENTION: ChronoDuration = ChronoDuration::days(90);

/// 夏令时切换可能跳过零点或使其重复。取该日期第一个存在的本地分钟。
fn local_day_start<Tz: TimeZone>(zone: &Tz, date: NaiveDate) -> anyhow::Result<i64> {
    let midnight = date.and_time(NaiveTime::MIN);
    (0..24 * 60)
        .find_map(|minute| {
            let local = midnight + ChronoDuration::minutes(minute);
            zone.from_local_datetime(&local)
                .earliest()
                .map(|time| time.timestamp())
        })
        .context("无法确定本地日期起点")
}

/// 本地 SQLite 数据库封装。
pub struct TrafficDb {
    conn: Connection,
}

impl TrafficDb {
    /// 打开或创建磁盘上的 SQLite 数据库。
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("无法创建数据库目录 {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db at {}", path.display()))?;
        Self::init(conn)
    }

    /// 创建内存数据库（用于单元测试）。
    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn execute_test_sql(&self, sql: &str) -> rusqlite::Result<()> {
        self.conn.execute_batch(sql)
    }

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 2500;
            PRAGMA cache_size = -1024;
            PRAGMA wal_autocheckpoint = 200;
            PRAGMA temp_store = FILE;

            CREATE TABLE IF NOT EXISTS traffic_minutely (
                exe_path    TEXT NOT NULL,
                app_name    TEXT NOT NULL,
                minute_ts   INTEGER NOT NULL,
                down_bytes  INTEGER NOT NULL DEFAULT 0,
                up_bytes    INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (exe_path, minute_ts)
            );
            CREATE INDEX IF NOT EXISTS idx_minutely_ts ON traffic_minutely(minute_ts);

            CREATE TABLE IF NOT EXISTS traffic_hourly (
                exe_path    TEXT NOT NULL,
                app_name    TEXT NOT NULL,
                hour_ts     INTEGER NOT NULL,
                down_bytes  INTEGER NOT NULL DEFAULT 0,
                up_bytes    INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (exe_path, hour_ts)
            );
            CREATE INDEX IF NOT EXISTS idx_hourly_ts ON traffic_hourly(hour_ts);

            CREATE TABLE IF NOT EXISTS traffic_daily (
                exe_path    TEXT NOT NULL,
                app_name    TEXT NOT NULL,
                day_key     TEXT NOT NULL,
                down_bytes  INTEGER NOT NULL DEFAULT 0,
                up_bytes    INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (exe_path, day_key)
            );
            CREATE INDEX IF NOT EXISTS idx_daily_key ON traffic_daily(day_key);

            CREATE TABLE IF NOT EXISTS rules (
                exe_path    TEXT PRIMARY KEY,
                rule_json   TEXT NOT NULL,
                updated_at  INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key         TEXT PRIMARY KEY,
                value       TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self { conn })
    }

    /// 在单个事务内批量写入流量增量（同时更新分钟、小时、天三张表）。
    /// `deltas` 每项为 `(exe_path, app_name, down_bytes, up_bytes)`。
    pub fn record_deltas<'a>(
        &mut self,
        now: DateTime<Local>,
        deltas: impl IntoIterator<Item = (&'a str, &'a str, u64, u64)>,
    ) -> anyhow::Result<()> {
        let ts = now.timestamp();
        let minute_ts = ts - ts.rem_euclid(60);
        let hour_ts = ts - ts.rem_euclid(SECONDS_PER_HOUR);
        let day_key = now.format("%Y-%m-%d").to_string();

        let tx = self.conn.transaction()?;
        {
            let mut stmt_min = tx.prepare_cached(
                "INSERT INTO traffic_minutely (exe_path, app_name, minute_ts, down_bytes, up_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(exe_path, minute_ts) DO UPDATE SET
                     app_name = excluded.app_name,
                     down_bytes = down_bytes + excluded.down_bytes,
                     up_bytes = up_bytes + excluded.up_bytes",
            )?;
            let mut stmt_hr = tx.prepare_cached(
                "INSERT INTO traffic_hourly (exe_path, app_name, hour_ts, down_bytes, up_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(exe_path, hour_ts) DO UPDATE SET
                     app_name = excluded.app_name,
                     down_bytes = down_bytes + excluded.down_bytes,
                     up_bytes = up_bytes + excluded.up_bytes",
            )?;
            let mut stmt_day = tx.prepare_cached(
                "INSERT INTO traffic_daily (exe_path, app_name, day_key, down_bytes, up_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(exe_path, day_key) DO UPDATE SET
                     app_name = excluded.app_name,
                     down_bytes = down_bytes + excluded.down_bytes,
                     up_bytes = up_bytes + excluded.up_bytes",
            )?;

            for (exe, name, down, up) in deltas {
                if down == 0 && up == 0 {
                    continue;
                }
                let d = i64::try_from(down)?;
                let u = i64::try_from(up)?;
                stmt_min.execute(params![exe, name, minute_ts, d, u])?;
                stmt_hr.execute(params![exe, name, hour_ts, d, u])?;
                stmt_day.execute(params![exe, name, &day_key, d, u])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 定期清理过期的细粒度分桶，避免数据库体积无限增长（天表永久保留）。
    pub fn prune_old_buckets(&mut self, now: DateTime<Local>) -> anyhow::Result<()> {
        let min_cutoff = (now - MINUTE_RETENTION).timestamp();
        let hr_cutoff = (now - HOURLY_RETENTION).timestamp();
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM traffic_minutely WHERE minute_ts < ?1",
            params![min_cutoff],
        )?;
        tx.execute(
            "DELETE FROM traffic_hourly WHERE hour_ts < ?1",
            params![hr_cutoff],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 清空全部历史流量统计表（保留规则与用户设置）。
    pub fn clear_history(&mut self) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM traffic_minutely;
             DELETE FROM traffic_hourly;
             DELETE FROM traffic_daily;",
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 查询指定时间维度的完整分析报告（时间分布桶 + 应用流量排行）。
    pub fn query_history(
        &self,
        range: HistoryRange,
        now: DateTime<Local>,
    ) -> anyhow::Result<HistoryReport> {
        let (buckets, apps) = match range {
            HistoryRange::LastHour => self.query_last_hour(now)?,
            HistoryRange::Today => self.query_today(now)?,
            HistoryRange::Last7Days => self.query_last_n_days(now, 7)?,
            HistoryRange::Last30Days => self.query_last_n_days(now, 30)?,
            HistoryRange::AllTime => self.query_all_time()?,
        };

        let mut total_down = 0u64;
        let mut total_up = 0u64;
        for app in &apps {
            total_down = total_down.saturating_add(app.down_bytes);
            total_up = total_up.saturating_add(app.up_bytes);
        }

        Ok(HistoryReport {
            range: Some(range),
            total_down,
            total_up,
            buckets,
            apps,
        })
    }

    fn query_last_hour(
        &self,
        now: DateTime<Local>,
    ) -> anyhow::Result<(Vec<HistoryBucket>, Vec<HistoryAppRow>)> {
        let cur_min = now.timestamp() - now.timestamp().rem_euclid(60);
        let start_min = cur_min - 59 * 60;

        let mut map: HashMap<i64, (u64, u64)> = HashMap::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT minute_ts, SUM(down_bytes), SUM(up_bytes)
                 FROM traffic_minutely
                 WHERE minute_ts >= ?1 AND minute_ts <= ?2
                 GROUP BY minute_ts",
            )?;
            let rows = stmt.query_map(params![start_min, cur_min], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?.max(0) as u64,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (ts, d, u) = row?;
                map.insert(ts, (d, u));
            }
        }

        let mut buckets = Vec::with_capacity(60);
        for idx in 0..60 {
            let ts = start_min + idx * 60;
            let (d, u) = map.get(&ts).copied().unwrap_or((0, 0));
            let dt = Local.timestamp_opt(ts, 0).single().unwrap_or(now);
            let label = if idx % 10 == 0 || idx == 59 {
                dt.format("%H:%M").to_string()
            } else {
                String::new()
            };
            buckets.push(HistoryBucket {
                label,
                full_label: dt.format("%H:%M").to_string(),
                down_bytes: d,
                up_bytes: u,
            });
        }

        let apps = self.query_apps_by_ts("traffic_minutely", "minute_ts", start_min, cur_min)?;
        Ok((buckets, apps))
    }

    fn query_today<Tz: TimeZone>(
        &self,
        now: DateTime<Tz>,
    ) -> anyhow::Result<(Vec<HistoryBucket>, Vec<HistoryAppRow>)>
    where
        Tz::Offset: std::fmt::Display,
    {
        let zone = now.timezone();
        let date = now.date_naive();
        let start = local_day_start(&zone, date)?;
        let end = local_day_start(&zone, date.succ_opt().context("日期超出范围")?)?;
        // 旧库小时桶按 UTC 整点对齐。时区偏移含半小时或 45 分钟时，直接用
        // 最近 48 小时的分钟桶重新对齐，可避免把前一天的尾段归到今天。
        let aligned =
            start.rem_euclid(SECONDS_PER_HOUR) == 0 && end.rem_euclid(SECONDS_PER_HOUR) == 0;
        let (table, column) = if aligned {
            ("traffic_hourly", "hour_ts")
        } else {
            ("traffic_minutely", "minute_ts")
        };
        let sql = format!(
            "SELECT ({column} - ?1) / ?3, SUM(down_bytes), SUM(up_bytes)
            FROM {table} WHERE {column} >= ?1 AND {column} < ?2 GROUP BY 1"
        );
        let count = (end - start + SECONDS_PER_HOUR - 1).div_euclid(SECONDS_PER_HOUR);
        let mut buckets = Vec::with_capacity(usize::try_from(count)?);
        for idx in 0..count {
            let ts = start + idx * SECONDS_PER_HOUR;
            let from = zone.timestamp_opt(ts, 0).single().context("无效的桶起点")?;
            let to = zone
                .timestamp_opt((ts + SECONDS_PER_HOUR).min(end) - 1, 0)
                .single()
                .context("无效的桶终点")?;
            let label = if idx % 3 == 0 || idx + 1 == count {
                from.format("%H:%M").to_string()
            } else {
                String::new()
            };
            let mut full_label = format!("{} - {}", from.format("%H:%M"), to.format("%H:%M"));
            if end - start != ChronoDuration::days(1).num_seconds() {
                full_label.push_str(&from.format(" %:z").to_string());
            }
            buckets.push(HistoryBucket {
                label,
                full_label,
                down_bytes: 0,
                up_bytes: 0,
            });
        }
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![start, end, SECONDS_PER_HOUR])?;
        while let Some(row) = rows.next()? {
            let index: usize = row.get(0)?;
            let bucket = buckets.get_mut(index).context("小时聚合索引超出日期范围")?;
            bucket.down_bytes = row.get::<_, i64>(1)?.max(0) as u64;
            bucket.up_bytes = row.get::<_, i64>(2)?.max(0) as u64;
        }
        let apps = self.query_apps_by_ts(table, column, start, end - 1)?;
        Ok((buckets, apps))
    }

    fn query_last_n_days(
        &self,
        now: DateTime<Local>,
        days: i64,
    ) -> anyhow::Result<(Vec<HistoryBucket>, Vec<HistoryAppRow>)> {
        let today = now.date_naive();
        let start_date = today - ChronoDuration::days(days - 1);
        let start_key = start_date.format("%Y-%m-%d").to_string();
        let end_key = today.format("%Y-%m-%d").to_string();

        let mut map: HashMap<String, (u64, u64)> = HashMap::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT day_key, SUM(down_bytes), SUM(up_bytes)
                 FROM traffic_daily
                 WHERE day_key >= ?1 AND day_key <= ?2
                 GROUP BY day_key",
            )?;
            let rows = stmt.query_map(params![&start_key, &end_key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?.max(0) as u64,
                    r.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?;
            for row in rows {
                let (k, d, u) = row?;
                map.insert(k, (d, u));
            }
        }

        let mut buckets = Vec::with_capacity(days as usize);
        let step = if days <= 7 { 1 } else { 5 };
        for offset in 0..days {
            let date = start_date + ChronoDuration::days(offset);
            let key = date.format("%Y-%m-%d").to_string();
            let (d, u) = map.get(&key).copied().unwrap_or((0, 0));
            let label = if offset % step == 0 || offset == days - 1 {
                date.format("%m-%d").to_string()
            } else {
                String::new()
            };
            buckets.push(HistoryBucket {
                label,
                full_label: key,
                down_bytes: d,
                up_bytes: u,
            });
        }

        let apps = self.query_apps_by_day_range(&start_key, &end_key)?;
        Ok((buckets, apps))
    }

    fn query_all_time(&self) -> anyhow::Result<(Vec<HistoryBucket>, Vec<HistoryAppRow>)> {
        let mut buckets = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(
                "SELECT day_key, SUM(down_bytes), SUM(up_bytes)
                 FROM traffic_daily
                 GROUP BY day_key
                 ORDER BY day_key ASC",
            )?;
            let raw: Vec<(String, u64, u64)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?.max(0) as u64,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ))
                })?
                .collect::<Result<_, _>>()?;

            let n = raw.len();
            let step = (n / 8).max(1);
            for (idx, (k, d, u)) in raw.into_iter().enumerate() {
                let short = k.get(5..10).unwrap_or(&k);
                let label = if idx % step == 0 || idx + 1 == n {
                    short.to_string()
                } else {
                    String::new()
                };
                buckets.push(HistoryBucket {
                    label,
                    full_label: k,
                    down_bytes: d,
                    up_bytes: u,
                });
            }
        }

        let mut stmt = self.conn.prepare_cached(
            "SELECT exe_path, MAX(app_name), SUM(down_bytes), SUM(up_bytes)
             FROM traffic_daily
             GROUP BY exe_path
             ORDER BY (SUM(down_bytes) + SUM(up_bytes)) DESC",
        )?;
        let apps = stmt
            .query_map([], |r| {
                Ok(HistoryAppRow {
                    exe_path: r.get(0)?,
                    app_name: r.get(1)?,
                    down_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                    up_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok((buckets, apps))
    }

    fn query_apps_by_ts(
        &self,
        table: &str,
        ts_col: &str,
        start_ts: i64,
        end_ts: i64,
    ) -> anyhow::Result<Vec<HistoryAppRow>> {
        let sql = format!(
            "SELECT exe_path, MAX(app_name), SUM(down_bytes), SUM(up_bytes)
             FROM {table}
             WHERE {ts_col} >= ?1 AND {ts_col} <= ?2
             GROUP BY exe_path
             ORDER BY (SUM(down_bytes) + SUM(up_bytes)) DESC"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt
            .query_map(params![start_ts, end_ts], |r| {
                Ok(HistoryAppRow {
                    exe_path: r.get(0)?,
                    app_name: r.get(1)?,
                    down_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                    up_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn query_apps_by_day_range(
        &self,
        start_key: &str,
        end_key: &str,
    ) -> anyhow::Result<Vec<HistoryAppRow>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT exe_path, MAX(app_name), SUM(down_bytes), SUM(up_bytes)
             FROM traffic_daily
             WHERE day_key >= ?1 AND day_key <= ?2
             GROUP BY exe_path
             ORDER BY (SUM(down_bytes) + SUM(up_bytes)) DESC",
        )?;
        let rows = stmt
            .query_map(params![start_key, end_key], |r| {
                Ok(HistoryAppRow {
                    exe_path: r.get(0)?,
                    app_name: r.get(1)?,
                    down_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                    up_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 查询每个程序在指定配额周期内的历史已用总流量（供重启后延续配额计数）。
    pub fn query_quota_baselines(
        &self,
        period: QuotaPeriod,
        now: DateTime<Local>,
    ) -> anyhow::Result<HashMap<String, u64>> {
        let today = now.date_naive();
        let Some(start) = period.start_date(today) else {
            return Ok(HashMap::new());
        };
        let start_key = start.format("%Y-%m-%d").to_string();
        let end_key = today.format("%Y-%m-%d").to_string();

        let mut stmt = self.conn.prepare_cached(
            "SELECT exe_path, SUM(down_bytes + up_bytes)
             FROM traffic_daily
             WHERE day_key >= ?1 AND day_key <= ?2
             GROUP BY exe_path",
        )?;
        let mut out = HashMap::new();
        let rows = stmt.query_map(params![&start_key, &end_key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
        })?;
        for row in rows {
            let (exe, total) = row?;
            out.insert(exe, total);
        }
        Ok(out)
    }

    /// 读取所有已保存的单程序管控规则。
    pub fn load_rules(&self) -> anyhow::Result<HashMap<String, AppRule>> {
        let mut stmt = self.conn.prepare("SELECT exe_path, rule_json FROM rules")?;
        let mut rules = HashMap::new();
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (key, json) = row?;
            match serde_json::from_str::<AppRule>(&json) {
                Ok(mut rule) => {
                    rule.exe_path = key.to_lowercase();
                    rules.insert(rule.exe_path.clone(), rule);
                }
                Err(e) => tracing::warn!("skip corrupt rule for {key}: {e}"),
            }
        }
        Ok(rules)
    }

    /// 保存或更新单条规则。
    pub fn save_rule(&self, rule: &AppRule) -> anyhow::Result<()> {
        let key = rule.exe_path.to_lowercase();
        let json = serde_json::to_string(rule)?;
        let ts = Local::now().timestamp();
        self.conn.execute(
            "INSERT INTO rules (exe_path, rule_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(exe_path) DO UPDATE SET
                 rule_json = excluded.rule_json,
                 updated_at = excluded.updated_at",
            params![key, json, ts],
        )?;
        Ok(())
    }

    /// 删除单条规则。
    pub fn delete_rule(&self, exe_path: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "DELETE FROM rules WHERE exe_path = ?1",
            params![exe_path.to_lowercase()],
        )?;
        Ok(())
    }

    /// 读取用户界面偏好设置。
    pub fn load_settings(&self) -> AppSettings {
        let res: rusqlite::Result<String> = self.conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![SETTINGS_KEY],
            |r| r.get(0),
        );
        match res {
            Ok(json) => serde_json::from_str(&json).unwrap_or_else(|error| {
                tracing::warn!(%error, "界面设置解析失败，本次使用默认设置");
                AppSettings::default()
            }),
            Err(rusqlite::Error::QueryReturnedNoRows) => AppSettings::default(),
            Err(error) => {
                tracing::warn!(%error, "界面设置读取失败，本次使用默认设置");
                AppSettings::default()
            }
        }
    }

    /// 保存用户界面偏好设置。
    pub fn save_settings(&self, settings: &AppSettings) -> anyhow::Result<()> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTINGS_KEY, json],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{QuotaAction, QuotaConfig};

    #[test]
    fn today_excludes_adjacent_dates_in_non_whole_hour_time_zones() {
        let mut db = TrafficDb::open_in_memory().unwrap();
        for offset_minutes in [330, 345, -210] {
            db.clear_history().unwrap();
            let zone = chrono::FixedOffset::east_opt(offset_minutes * 60).unwrap();
            let date = zone.with_ymd_and_hms(2025, 1, 2, 0, 0, 0).unwrap();
            for (minute, bytes) in [(-1, 10), (0, 20), (1439, 30), (1440, 40)] {
                let time = (date + ChronoDuration::minutes(minute)).with_timezone(&Local);
                db.record_deltas(time, [("a.exe", "A", bytes, 0)]).unwrap();
            }
            let (buckets, apps) = db.query_today(date).unwrap();
            assert_eq!(buckets.len(), 24);
            assert_eq!(buckets[0].down_bytes, 20);
            assert_eq!(buckets[23].down_bytes, 30);
            assert_eq!(apps[0].down_bytes, 50);
            assert_eq!(buckets[0].full_label, "00:00 - 00:59");
        }
    }

    #[test]
    fn records_and_queries_all_history_ranges() {
        let mut db = TrafficDb::open_in_memory().unwrap();
        let now = Local.with_ymd_and_hms(2025, 1, 15, 12, 0, 0).unwrap();

        db.record_deltas(
            now,
            [
                ("c:\\app\\chrome.exe", "chrome.exe", 2000, 500),
                ("c:\\app\\steam.exe", "steam.exe", 5000, 100),
            ],
        )
        .unwrap();
        // 写入昨天的数据验证 7天/30天/全部
        db.record_deltas(
            now - ChronoDuration::days(1),
            [("c:\\app\\chrome.exe", "chrome.exe", 3000, 1000)],
        )
        .unwrap();

        let hour = db.query_history(HistoryRange::LastHour, now).unwrap();
        assert_eq!(hour.buckets.len(), 60);
        assert_eq!(hour.total_down, 7000);
        assert_eq!(hour.total_up, 600);
        assert_eq!(hour.apps[0].app_name, "steam.exe");

        let today = db.query_history(HistoryRange::Today, now).unwrap();
        assert_eq!(today.buckets.len(), 24);
        assert_eq!(today.total_down, 7000);

        let week = db.query_history(HistoryRange::Last7Days, now).unwrap();
        assert_eq!(week.buckets.len(), 7);
        assert_eq!(week.total_down, 10_000);
        assert_eq!(week.total_up, 1600);
        assert_eq!(week.apps[0].app_name, "chrome.exe");

        let month = db.query_history(HistoryRange::Last30Days, now).unwrap();
        assert_eq!(month.buckets.len(), 30);
        assert_eq!(month.total_down, 10_000);

        let all = db.query_history(HistoryRange::AllTime, now).unwrap();
        assert_eq!(all.total_down, 10_000);

        let daily_quota = db.query_quota_baselines(QuotaPeriod::Daily, now).unwrap();
        assert_eq!(daily_quota.get("c:\\app\\chrome.exe").copied(), Some(2500));
        let weekly_quota = db.query_quota_baselines(QuotaPeriod::Weekly, now).unwrap();
        assert_eq!(weekly_quota.get("c:\\app\\chrome.exe").copied(), Some(6500));
    }

    #[test]
    fn persists_rules_and_settings() {
        let db = TrafficDb::open_in_memory().unwrap();
        let mut rule = AppRule::new("C:\\Apps\\Demo.exe");
        rule.down_limit = Some(512 * 1024);
        rule.quota = Some(QuotaConfig {
            enabled: true,
            period: QuotaPeriod::Daily,
            limit_bytes: 1024 * 1024 * 100,
            action: QuotaAction::Block,
        });
        db.save_rule(&rule).unwrap();

        let loaded = db.load_rules().unwrap();
        assert_eq!(loaded.len(), 1);
        let got = loaded.get("c:\\apps\\demo.exe").unwrap();
        assert_eq!(got.down_limit, Some(512 * 1024));
        assert_eq!(got.quota.as_ref().unwrap().action, QuotaAction::Block);

        let settings = AppSettings {
            language: "zh-CN".into(),
            dark_mode: false,
            close_to_tray: false,
            minimize_to_tray: true,
            pinned_apps: vec!["python".into(), "google chrome".into()],
            show_unattributed: false,
            ..Default::default()
        };
        db.save_settings(&settings).unwrap();
        let got_settings = db.load_settings();
        assert_eq!(got_settings.language, "zh-CN");
        assert!(!got_settings.dark_mode);
        assert!(got_settings.minimize_to_tray);
        assert_eq!(got_settings.pinned_apps, vec!["python", "google chrome"]);
        assert!(!got_settings.show_unattributed);
    }
}
