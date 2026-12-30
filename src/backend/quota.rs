//! 流量阈值（配额）计算与最终生效管控策略合成。

use std::collections::HashMap;

use crate::types::{AppRule, QuotaAction, QuotaPeriod, QuotaStatus};

/// 供数据包引擎热路径直接读取的生效管控策略（已合并基础规则与配额超额动作）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveControl {
    pub blocked: bool,
    pub down_limit: Option<u64>,
    pub up_limit: Option<u64>,
}

/// 合并两个可选上限，取更严格（较小）的那个。
fn stricter_limit(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// 给定全部规则、本次各程序累计字节、以及 DB 周期历史累计（含今日/7天/30天），
/// 计算：
/// 1. 各程序的实时配额状态（供 UI 展示进度条和预警状态）；
/// 2. 各程序最终生效的限速/断网策略（供引擎热路径无锁查表执行）。
pub fn evaluate_controls(
    rules: &HashMap<String, AppRule>,
    session_totals: &HashMap<String, u64>,
    daily_totals: &HashMap<String, u64>,
    weekly_totals: &HashMap<String, u64>,
    monthly_totals: &HashMap<String, u64>,
) -> (
    HashMap<String, QuotaStatus>,
    HashMap<String, EffectiveControl>,
) {
    let mut quota_statuses = HashMap::new();
    let mut effective_map = HashMap::new();

    for (exe, rule) in rules {
        if !rule.enabled || !super::sockets::is_controllable(exe) {
            continue;
        }

        let mut eff = EffectiveControl {
            blocked: rule.blocked,
            down_limit: rule.down_limit,
            up_limit: rule.up_limit,
        };

        if let Some(q) = &rule.quota
            && q.enabled
            && q.limit_bytes > 0
        {
            let used = match q.period {
                QuotaPeriod::Session => session_totals.get(exe).copied().unwrap_or(0),
                QuotaPeriod::Daily => daily_totals.get(exe).copied().unwrap_or(0),
                QuotaPeriod::Weekly => weekly_totals.get(exe).copied().unwrap_or(0),
                QuotaPeriod::Monthly => monthly_totals.get(exe).copied().unwrap_or(0),
            };
            let exceeded = used >= q.limit_bytes;

            if exceeded {
                match q.action {
                    QuotaAction::AlertOnly => {}
                    QuotaAction::Block => {
                        eff.blocked = true;
                    }
                    QuotaAction::Throttle {
                        down_limit,
                        up_limit,
                    } => {
                        eff.down_limit = stricter_limit(eff.down_limit, down_limit);
                        eff.up_limit = stricter_limit(eff.up_limit, up_limit);
                    }
                }
            }

            quota_statuses.insert(
                exe.clone(),
                QuotaStatus {
                    period: q.period,
                    used_bytes: used,
                    limit_bytes: q.limit_bytes,
                    exceeded,
                    action: q.action,
                },
            );
        }

        if eff.blocked || eff.down_limit.is_some() || eff.up_limit.is_some() {
            effective_map.insert(exe.clone(), eff);
        }
    }

    (quota_statuses, effective_map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::QuotaConfig;

    #[test]
    fn quota_exceeded_triggers_throttle_and_block() {
        let mut rules = HashMap::new();
        let mut r1 = AppRule::new("c:\\a.exe");
        r1.down_limit = Some(2_000_000);
        r1.quota = Some(QuotaConfig {
            enabled: true,
            period: QuotaPeriod::Daily,
            limit_bytes: 1000,
            action: QuotaAction::Throttle {
                down_limit: Some(500_000),
                up_limit: Some(100_000),
            },
        });
        rules.insert(r1.exe_path.clone(), r1);

        let mut r2 = AppRule::new("c:\\b.exe");
        r2.quota = Some(QuotaConfig {
            enabled: true,
            period: QuotaPeriod::Session,
            limit_bytes: 500,
            action: QuotaAction::Block,
        });
        rules.insert(r2.exe_path.clone(), r2);

        let session = HashMap::from([("c:\\b.exe".into(), 600)]);
        let daily = HashMap::from([("c:\\a.exe".into(), 1200)]);
        let empty = HashMap::new();

        let (qs, eff) = evaluate_controls(&rules, &session, &daily, &empty, &empty);
        assert!(qs.get("c:\\a.exe").unwrap().exceeded);
        assert_eq!(eff.get("c:\\a.exe").unwrap().down_limit, Some(500_000));
        assert_eq!(eff.get("c:\\a.exe").unwrap().up_limit, Some(100_000));
        assert!(eff.get("c:\\b.exe").unwrap().blocked);
    }
}
