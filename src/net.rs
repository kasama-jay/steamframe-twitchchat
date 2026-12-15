use std::{sync::Arc, time::Duration};

pub const USER_AGENT: &str = concat!("SteamFrame-TwitchChat/", env!("CARGO_PKG_VERSION"));

#[allow(
    deprecated,
    reason = "Use the same ring crypto provider as the anonymous Twitch IRC client"
)]
pub fn http_agent(timeout_secs: u64) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::config::Config::builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .timeout_connect(Some(Duration::from_secs(4)))
        .https_only(true)
        .max_redirects(0)
        .proxy(None)
        .max_idle_connections(8)
        .build()
        .into()
}
