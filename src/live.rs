//! What the service shows at this moment, handed to a program that draws pages for
//! somebody who changes the settings. That one may have no rights at all.
use crate::metrics::{Kind, Metric, Metrics};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;
use std::{env, fs, io};

/// The name of the credential of systemd that holds it.
const CREDENTIAL: &str = "live";
/// How long the service may take to tell it.
const TELL_TIME: Duration = Duration::from_secs(10);

/// The samples of a chart, the oldest first.
#[derive(Debug, PartialEq)]
pub struct Chart {
    pub metric: String,
    /// The time between two of them, which tells apart charts of the same metric.
    pub period_ms: u64,
    pub samples: Vec<Option<f64>>,
}

pub fn write(metrics: &Metrics, charts: &[Chart]) -> String {
    let metric = |m: Metric| json!([m.value, m.unit, m.num, m.kind.name()]);
    let metrics: Map<_, _> = metrics.list().into_iter().map(|(k, m)| (k, metric(m))).collect();
    let chart = |c: &Chart| json!([c.metric, c.period_ms, c.samples]);
    json!({ "metrics": metrics, "charts": charts.iter().map(chart).collect::<Vec<_>>() })
        .to_string()
}

/// Puts the values into `metrics` and returns the charts. What another version wrote
/// in another way is left out.
pub fn read(text: &str, metrics: &Metrics) -> serde_json::Result<Vec<Chart>> {
    let all: Value = serde_json::from_str(text)?;
    for (key, m) in all["metrics"].as_object().into_iter().flatten() {
        let text = |i: usize| m[i].as_str().map(str::to_owned);
        if let (Some(value), Some(unit), Some(kind)) =
            (text(0), text(1), m[3].as_str().and_then(Kind::named))
        {
            metrics.copy(key, Metric { value, unit, num: m[2].as_f64(), kind });
        }
    }
    let chart = |c: &Value| {
        let samples = c[2].as_array()?.iter().map(Value::as_f64).collect();
        Some(Chart { metric: c[0].as_str()?.to_owned(), period_ms: c[1].as_u64()?, samples })
    };
    Ok(all["charts"].as_array().into_iter().flatten().filter_map(chart).collect())
}

/// What is in a file, or what the service tells at its socket.
pub fn fetch(path: &Path) -> io::Result<String> {
    let ask = || {
        if !fs::metadata(path)?.file_type().is_socket() {
            return fs::read_to_string(path);
        }
        let mut service = UnixStream::connect(path)?;
        service.set_read_timeout(Some(TELL_TIME))?;
        let mut text = String::new();
        service.read_to_string(&mut text).map(|_| text)
    };
    ask().map_err(|e| io::Error::other(format!("cannot read {}: {e}", path.display())))
}

/// What systemd read for this program from the service's socket, if it did.
pub fn credential() -> io::Result<Option<String>> {
    let Some(dir) = env::var_os("CREDENTIALS_DIRECTORY") else { return Ok(None) };
    match fs::read_to_string(Path::new(&dir).join(CREDENTIAL)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        text => text.map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_the_same() {
        let (from, to) = (Metrics::default(), Metrics::default());
        from.bitrate("rate", 1234.6);
        from.number("t", 48.17, 1, "°C");
        from.word("state", "Charging");
        from.icon("icon", "battery");
        from.text("name", "a \"b\"");
        let charts = [Chart {
            metric: "rate".to_owned(),
            period_ms: 5000,
            samples: vec![None, Some(0.1), Some(1234.6)],
        }];
        assert_eq!(read(&write(&from, &charts), &to).unwrap(), charts);
        assert_eq!(to.list(), from.list());
        assert!(read("x", &to).is_err());
        assert_eq!(read("{\"metrics\": {\"a\": 1}, \"charts\": [1]}", &to).unwrap(), []);
        assert_eq!(to.list(), from.list());
    }
}
