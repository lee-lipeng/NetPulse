//! 在快照上计算流量排行。记录时保存的名称可用于已卸载程序，渲染时无需重新读取 PE 文件。

use super::{HistoryCacheKey, HistoryRankCache, HistorySort, HistoryViewState, RankedApp};
use crate::backend::sockets::{SYSTEM_EXE, UNKNOWN_EXE, display_name};
use crate::i18n::{Lang, tr, trf};
use crate::types::{HistoryAppRow, HistoryReport};
use crate::units::format_bytes;
use std::cmp::Reverse;
use std::collections::HashMap;

impl HistoryViewState {
    pub(super) fn refresh_rank(&mut self, history_gen: u64) {
        let total_f = self.report.total_bytes().max(1) as f64;
        let cur_key = HistoryCacheKey {
            history_gen,
            group_by_app: self.group_by_app,
            sort: self.sort,
            sort_desc: self.sort_desc,
            lang_id: Lang::current().id(),
        };
        if self.rank_cache.as_ref().is_some_and(|c| c.key == cur_key) {
            return;
        }
        let mut ranked = build_ranked_apps(&self.report, self.group_by_app);
        let top_consumer = ranked
            .iter()
            .max_by_key(|a| (a.total_bytes(), Reverse(&a.primary_exe)))
            .map(|a| {
                let pct = (a.total_bytes() as f64 / total_f) * 100.0;
                (
                    a.primary_exe.clone(),
                    a.title.clone(),
                    format!("{} ({:.1}%)", format_bytes(a.total_bytes()), pct),
                )
            });
        let sort = self.sort;
        let sort_desc = self.sort_desc;
        ranked.sort_by(|a, b| {
            let ord = match sort {
                HistorySort::Name => a.title_lower.cmp(&b.title_lower),
                HistorySort::Total => a.total_bytes().cmp(&b.total_bytes()),
                HistorySort::Down => a.down_bytes.cmp(&b.down_bytes),
                HistorySort::Up => a.up_bytes.cmp(&b.up_bytes),
            };
            if sort_desc { ord.reverse() } else { ord }
                .then_with(|| a.title_lower.cmp(&b.title_lower))
                .then_with(|| a.primary_exe.cmp(&b.primary_exe))
        });
        self.rank_cache = Some(HistoryRankCache {
            key: cur_key,
            ranked,
            top_consumer,
        });
    }
}

fn history_title(row: &HistoryAppRow) -> String {
    if matches!(row.exe_path.as_str(), SYSTEM_EXE | UNKNOWN_EXE) || row.app_name.trim().is_empty() {
        display_name(&row.exe_path)
    } else {
        row.app_name.clone()
    }
}

fn build_ranked_apps(report: &HistoryReport, group_by_app: bool) -> Vec<RankedApp> {
    let mut ranked: Vec<RankedApp> = Vec::new();
    // 同名组只维护当前总量与流量最大的可执行文件，避免对每一个分组再排序。
    let mut buckets: HashMap<String, (usize, u64)> = HashMap::new();
    for row in &report.apps {
        let title = history_title(row);
        let title_lower = title.trim().to_lowercase();
        let total = row.down_bytes.saturating_add(row.up_bytes);
        if group_by_app {
            if let Some((idx, largest)) = buckets.get_mut(&title_lower) {
                let item = &mut ranked[*idx];
                item.down_bytes = item.down_bytes.saturating_add(row.down_bytes);
                item.up_bytes = item.up_bytes.saturating_add(row.up_bytes);
                item.instance_count += 1;
                if total > *largest || (total == *largest && row.exe_path < item.primary_exe) {
                    *largest = total;
                    item.primary_exe.clone_from(&row.exe_path);
                    item.title = title;
                }
                continue;
            }
            buckets.insert(title_lower.clone(), (ranked.len(), total));
        }
        ranked.push(RankedApp {
            title,
            title_lower,
            subtitle: String::new(),
            primary_exe: row.exe_path.clone(),
            down_bytes: row.down_bytes,
            up_bytes: row.up_bytes,
            instance_count: 1,
        });
    }
    for item in &mut ranked {
        item.subtitle = if item.instance_count > 1 {
            trf!(SubAppsSummary, count = item.instance_count)
        } else {
            compact_exe_subtitle(&item.primary_exe, &item.title)
        };
    }
    ranked
}

fn compact_exe_subtitle(exe_path: &str, title: &str) -> String {
    if exe_path == SYSTEM_EXE {
        return "NT Kernel · PID 4".to_string();
    }
    if exe_path == UNKNOWN_EXE {
        return tr!(SyntheticUnknown).to_string();
    }
    let file = std::path::Path::new(exe_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe_path.to_string());
    if file.eq_ignore_ascii_case(title) {
        exe_path.to_string()
    } else {
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_uses_saved_names_and_resolves_equal_usage_consistently() {
        let mut state = HistoryViewState::default();
        for name in ["c", "b", "a"] {
            state.report.apps.push(HistoryAppRow {
                exe_path: format!("{name}.exe"),
                app_name: "归档软件".into(),
                down_bytes: 123,
                up_bytes: 456,
            });
        }
        state.refresh_rank(1);
        let rows = &state.rank_cache.as_ref().unwrap().ranked;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].primary_exe, "a.exe");
        assert_eq!(rows[0].total_bytes(), (123 + 456) * 3);
        state.group_by_app = false;
        state.refresh_rank(1);
        let rows = &state.rank_cache.as_ref().unwrap().ranked;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].primary_exe, "a.exe");
    }
}
