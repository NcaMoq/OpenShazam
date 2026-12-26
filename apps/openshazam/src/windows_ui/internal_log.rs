use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn log_internal_error(event: &'static str, code: Option<i32>) {
    let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let directory = Path::new(&local_app_data).join("OpenShazam").join("Logs");
    if fs::create_dir_all(&directory).is_err() {
        return;
    }
    let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("OpenShazam.log"))
    else {
        return;
    };

    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let _ = writeln!(file, "{}", format_log_line(timestamp_ms, event, code));
}

pub(crate) fn log_internal_failure<T>(event: &'static str, _details: &T) {
    log_internal_error(event, None);
}

fn format_log_line(timestamp_ms: u128, event: &'static str, code: Option<i32>) -> String {
    let code = code.map_or_else(
        || "none".to_owned(),
        |value| format!("0x{:08X}", value as u32),
    );
    format!("{timestamp_ms} event={event} code={code}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_line_format_only_accepts_static_event_and_numeric_code() {
        let line = format_log_line(123, "recognition.transport", Some(0x8000_4005u32 as i32));
        assert_eq!(line, "123 event=recognition.transport code=0x80004005");
        assert!(!line.contains("http"));
    }
}
