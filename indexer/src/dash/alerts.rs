//! Dashboard alerts (monitoring-dashboard plan unit snapshot, spec "Alerts"). Page-only alerts
//! with the defaults from the intent: lag_s > 60, store_bytes >= 90 % of store_max_bytes,
//! free_bytes < 10 GB. No hysteresis: an alert fires exactly while its value is over the line
//! (AC6). lag_s None (no live watermark yet) fires the lag alert with value "no live data".

use serde::Serialize;

/// Alert thresholds (the `--alert-*` flags of `suix dash`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlertThresholds {
    pub lag_s: f64,
    pub store_pct: f64,
    pub free_bytes: u64,
}

impl Default for AlertThresholds {
    fn default() -> Self {
        Self {
            lag_s: 60.0,
            store_pct: 90.0,
            free_bytes: 10_000_000_000,
        }
    }
}

/// One alert: `{id, firing, value, threshold}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alert {
    pub id: String,
    pub firing: bool,
    pub value: Option<f64>,
    /// Set when the value is not a number ("no live data").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_text: Option<String>,
    pub threshold: f64,
}

/// The three alerts of one sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Alerts {
    pub lag: Alert,
    pub store: Alert,
    pub free: Alert,
}

impl Alerts {
    /// In page order: lag, store, free.
    pub fn into_vec(self) -> Vec<Alert> {
        vec![self.lag, self.store, self.free]
    }
}

/// The alerts for one sample's lag, store bytes and free bytes.
pub fn evaluate(
    t: &AlertThresholds,
    lag_s: Option<f64>,
    store_bytes: u64,
    store_max_bytes: u64,
    free_bytes: u64,
) -> Alerts {
    let lag = Alert {
        id: "lag".into(),
        firing: lag_s.is_none_or(|lag| lag > t.lag_s),
        value: lag_s,
        value_text: lag_s.is_none().then(|| "no live data".to_string()),
        threshold: t.lag_s,
    };
    let store_pct = if store_max_bytes == 0 {
        0.0
    } else {
        store_bytes as f64 * 100.0 / store_max_bytes as f64
    };
    let store = Alert {
        id: "store".into(),
        firing: store_max_bytes > 0 && store_pct >= t.store_pct,
        value: Some(store_pct),
        value_text: None,
        threshold: t.store_pct,
    };
    let free = Alert {
        id: "free".into(),
        firing: free_bytes < t.free_bytes,
        value: Some(free_bytes as f64),
        value_text: None,
        threshold: t.free_bytes as f64,
    };
    Alerts { lag, store, free }
}
