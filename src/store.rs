//! Настройки и статистика — те же файлы и тот же формат, что у Python-версии
//! (%APPDATA%\NetMeter\config.json, usage.json, sdr_cs2.json), поэтому ничего не теряется.

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::util::{data_dir, log};

pub fn load_json(p: &PathBuf) -> Value {
    fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

/// Запись через временный файл — чтобы не испортить файл при выключении ПК.
pub fn save_json(p: &PathBuf, v: &Value) {
    let tmp = p.with_extension("tmp");
    match serde_json::to_vec_pretty(v) {
        Ok(b) => {
            if fs::write(&tmp, b).is_ok() {
                let _ = fs::rename(&tmp, p);
            }
        }
        Err(e) => log(&format!("save_json: {e}")),
    }
}

pub struct Config {
    pub v: Map<String, Value>,
    path: PathBuf,
}

impl Config {
    pub fn load() -> Self {
        let path = data_dir().join("config.json");
        let mut v = match load_json(&path) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let defaults = json!({
            "target": "sto", "bits": false, "offset_right": null, "hide_fullscreen": true,
            "sum_mode": "day", "month_limit_gb": 0, "ping_offset": 0, "ping_offsets": {},
            "custom_targets": [],
            // при первом запуске — только скорость и трафик; пинг на виджете и оверлей включаются в настройках
            "widget_ping": false, "overlay": false, "overlay_fps": true
        });
        for (k, d) in defaults.as_object().unwrap() {
            v.entry(k.clone()).or_insert(d.clone());
        }
        Config { v, path }
    }
    pub fn save(&self) {
        save_json(&self.path, &Value::Object(self.v.clone()));
    }
    pub fn s(&self, k: &str) -> String {
        self.v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
    }
    pub fn b(&self, k: &str) -> bool {
        self.v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
    }
    pub fn f(&self, k: &str) -> Option<f64> {
        self.v.get(k).and_then(|x| x.as_f64())
    }
    pub fn set(&mut self, k: &str, val: Value) {
        self.v.insert(k.to_string(), val);
        self.save();
    }
    /// Только явные пользовательские поправки. Старые автоматические оценки не применяем.
    pub fn offset_for(&self, code: &str, is_region: bool) -> f64 {
        if !is_region {
            return 0.0;
        }
        if let Some(o) = self.v.get("ping_offsets").and_then(|m| m.get(code)).and_then(|x| x.as_f64()) {
            return o; // подогнано вручную
        }
        self.f("ping_offset").unwrap_or(0.0)
    }
    /// Свои адреса: [(название, адрес)].
    pub fn custom_targets(&self) -> Vec<(String, String)> {
        self.v.get("custom_targets").and_then(|x| x.as_array()).map(|a| {
            a.iter().filter_map(|t| {
                Some((t.get("name")?.as_str()?.to_string(), t.get("addr")?.as_str()?.to_string()))
            }).collect()
        }).unwrap_or_default()
    }
}

/// Статистика трафика: {"days": {"2026-12-03": [rx, tx]}, "peaks": {"2026-12-03": [down, up]}}
pub struct Usage {
    pub v: Value,
    path: PathBuf,
}

impl Usage {
    pub fn load() -> Self {
        let path = data_dir().join("usage.json");
        let mut v = load_json(&path);
        if !v.is_object() {
            v = json!({});
        }
        for k in ["days", "peaks"] {
            if !v.get(k).map_or(false, |x| x.is_object()) {
                v[k] = json!({});
            }
        }
        Usage { v, path }
    }
    pub fn save(&self) {
        save_json(&self.path, &self.v);
    }
    /// Запомнить счётчики адаптеров (и когда включился компьютер) — чтобы после перезапуска
    /// NetMeter досчитать трафик, прошедший, пока он был закрыт (обновление, вылет, ручной выход).
    pub fn remember(&mut self, counters: &std::collections::HashMap<u64, (u64, u64)>, boot: u64) {
        let m: serde_json::Map<String, Value> = counters.iter().map(|(k, (r, t))| (k.to_string(), json!([r, t]))).collect();
        self.v["counters"] = Value::Object(m);
        self.v["boot"] = json!(boot);
    }

    /// Сколько прошло через адаптеры, пока NetMeter не работал: (принято, отправлено).
    /// Только если компьютер с тех пор не перезагружался — иначе счётчики Windows обнулились.
    pub fn missed(&self, now: &std::collections::HashMap<u64, (u64, u64)>, boot: u64) -> (u64, u64) {
        let saved_boot = self.v["boot"].as_u64().unwrap_or(0);
        if saved_boot == 0 || saved_boot.abs_diff(boot) > 10 {
            return (0, 0);
        }
        let (mut rx, mut tx) = (0u64, 0u64);
        if let Some(m) = self.v["counters"].as_object() {
            for (k, v) in m {
                let Ok(luid) = k.parse::<u64>() else { continue };
                let (Some(r0), Some(t0)) = (v[0].as_u64(), v[1].as_u64()) else { continue };
                if let Some((r, t)) = now.get(&luid) {
                    rx += r.saturating_sub(r0);
                    tx += t.saturating_sub(t0);
                }
            }
        }
        (rx, tx)
    }

    /// Закрытый период заканчивается на стартовом снимке. Скорости считаем только после него.
    pub fn sample(&mut self, day: &str, prev: &std::collections::HashMap<u64, (u64, u64)>,
                  cur: &std::collections::HashMap<u64, (u64, u64)>, boot: u64, elapsed: f64, first: bool) -> (f64, f64) {
        let (miss_rx, miss_tx) = if first {
            self.missed(if prev.is_empty() { cur } else { prev }, boot)
        } else {
            (0, 0)
        };
        let (mut rx, mut tx) = (0, 0);
        for (k, (r, t)) in cur {
            if let Some((r0, t0)) = prev.get(k) {
                rx += r.saturating_sub(*r0);
                tx += t.saturating_sub(*t0);
            }
        }
        let speed = (rx as f64 / elapsed, tx as f64 / elapsed);
        self.add(day, rx + miss_rx, tx + miss_tx, speed.0, speed.1);
        // Любое сохранение, в том числе при выходе, содержит согласованные итоги и счётчики.
        self.remember(cur, boot);
        speed
    }

    pub fn add(&mut self, day: &str, rx: u64, tx: u64, down: f64, up: f64) {
        let d = &mut self.v["days"][day];
        let (r0, t0) = (d.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0),
                        d.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0));
        *d = json!([r0 + rx as f64, t0 + tx as f64]);
        let p = &mut self.v["peaks"][day];
        let (pd, pu) = (p.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0),
                        p.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0));
        *p = json!([pd.max(down), pu.max(up)]);
    }
    pub fn day_total(&self, day: &str) -> f64 {
        let d = &self.v["days"][day];
        d.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0) + d.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0)
    }
    pub fn month_total(&self, ym: &str) -> f64 {
        self.v["days"].as_object().map(|m| {
            m.iter().filter(|(k, _)| k.starts_with(ym)).map(|(_, d)| {
                d.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0) + d.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0)
            }).sum()
        }).unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn restart_counts_offline_and_first_interval_once() {
        let mut u = Usage { path: PathBuf::new(), v: json!({"days": {}, "peaks": {}}) };
        let snapshot = |r, t| HashMap::from([(7u64, (r, t))]);
        u.remember(&snapshot(100, 50), 1234);
        let speed = u.sample("day", &snapshot(130, 60), &snapshot(150, 70), 1234, 2.0, true);
        assert_eq!(speed, (10.0, 5.0));
        assert_eq!(u.day_total("day"), 70.0);
        u.sample("day", &snapshot(150, 70), &snapshot(170, 90), 1234, 1.0, false);
        assert_eq!(u.day_total("day"), 110.0);
        assert_eq!(u.missed(&snapshot(170, 90), 1234), (0, 0));
        assert_eq!(u.missed(&snapshot(171, 95), 9999), (0, 0));
        assert_eq!(u.missed(&snapshot(0, 95), 1234), (0, 5));
        u.sample("day", &HashMap::new(), &snapshot(172, 92), 1234, 1.0, true);
        assert_eq!(u.day_total("day"), 114.0);
    }

    #[test]
    fn only_manual_offsets_change_readings() {
        let mut cfg = Config { v: Map::new(), path: PathBuf::new() };
        cfg.v.insert("auto_offsets".into(), json!({"sto":11}));
        assert_eq!(cfg.offset_for("sto", true), 0.0);
        cfg.v.insert("ping_offsets".into(), json!({"sto":-3}));
        assert_eq!(cfg.offset_for("sto", true), -3.0);
        assert_eq!(cfg.offset_for("sto", false), 0.0);
    }
}
