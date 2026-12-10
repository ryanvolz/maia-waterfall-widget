use crate::spectrum_client::ConnectionState;

/// Turns connection state changes into at most one notice per event.
#[derive(Debug, Default)]
pub struct ConnectionMonitor {
    url: String,
    connected_since_set: bool,
    in_outage: bool,
    first_failure_reported: bool,
}

impl ConnectionMonitor {
    pub fn set_url(&mut self, url: &str) {
        *self = Self { url: url.to_string(), ..Default::default() };
    }

    /// Returns `(kind, message)` where kind is "info" or "warning".
    pub fn on_state(&mut self, state: ConnectionState) -> Option<(&'static str, String)> {
        match state {
            ConnectionState::Connecting => None,
            ConnectionState::Connected => {
                self.connected_since_set = true;
                if std::mem::take(&mut self.in_outage) {
                    Some(("info", format!("Spectrum connection restored: {}", self.url)))
                } else {
                    None
                }
            }
            ConnectionState::Disconnected => {
                if self.connected_since_set {
                    if self.in_outage {
                        None
                    } else {
                        self.in_outage = true;
                        Some(("warning", format!("Spectrum connection lost: {}", self.url)))
                    }
                } else if self.first_failure_reported {
                    None
                } else {
                    self.first_failure_reported = true;
                    Some(("warning", format!("Could not connect to {}", self.url)))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConnectionState::*;

    fn kinds(m: &mut ConnectionMonitor, states: &[ConnectionState]) -> Vec<&'static str> {
        states.iter().filter_map(|s| m.on_state(*s).map(|(k, _)| k)).collect()
    }

    fn monitor(url: &str) -> ConnectionMonitor {
        let mut m = ConnectionMonitor::default();
        m.set_url(url);
        m
    }

    #[test]
    fn first_try_fails_warns_once() {
        let mut m = monitor("ws://h/x");
        assert_eq!(kinds(&mut m, &[Connecting, Disconnected, Connecting, Disconnected]), ["warning"]);
    }

    #[test]
    fn drop_warns_once_and_retries_stay_quiet() {
        let mut m = monitor("ws://h/x");
        let k = kinds(&mut m, &[Connecting, Connected, Disconnected, Connecting, Disconnected, Connecting, Disconnected]);
        assert_eq!(k, ["warning"]);
    }

    #[test]
    fn drop_then_restore_gives_one_info_and_first_connect_is_silent() {
        let mut m = monitor("ws://h/x");
        assert_eq!(kinds(&mut m, &[Connecting, Connected]), Vec::<&str>::new());
        let k = kinds(&mut m, &[Disconnected, Connecting, Connected]);
        assert_eq!(k, ["warning", "info"]);
    }

    #[test]
    fn setting_url_again_resets() {
        let mut m = monitor("ws://h/x");
        assert_eq!(kinds(&mut m, &[Disconnected]), ["warning"]);
        m.set_url("ws://h/y");
        let (kind, msg) = m.on_state(Disconnected).unwrap();
        assert_eq!(kind, "warning");
        assert!(msg.contains("ws://h/y"));
    }
}
