//! Self-signed HTTPS for the send page (plan §11, §12): browsers only allow screen and
//! camera capture on secure pages. The certificate is kept on disk so the browser's
//! "proceed anyway" choice keeps working, and made again when the machine's IPs change.
use rcgen::generate_simple_self_signed;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;

/// Names the certificate must cover: localhost plus every given IP.
pub fn wanted_names(ips: &[IpAddr]) -> Vec<String> {
    let mut v = vec!["localhost".to_string()];
    for ip in ips {
        let s = ip.to_string();
        if !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

/// Load the certificate from `dir`, or make a new one when it is missing or lacks a name.
/// Returns the DER certificate and PKCS#8 key.
pub fn load_or_create(dir: &Path, ips: &[IpAddr]) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let names = wanted_names(ips);
    let (cert_p, key_p, names_p) = (dir.join("cert.der"), dir.join("key.der"), dir.join("names.txt"));
    if let (Ok(c), Ok(k), Ok(n)) = (std::fs::read(&cert_p), std::fs::read(&key_p), std::fs::read_to_string(&names_p)) {
        let have: Vec<&str> = n.lines().collect();
        if names.iter().all(|w| have.contains(&w.as_str())) {
            return Ok((c, k));
        }
    }
    let ck = generate_simple_self_signed(names.clone())?;
    let cert = ck.cert.der().to_vec();
    let key = ck.signing_key.serialize_der();
    std::fs::create_dir_all(dir)?;
    std::fs::write(&cert_p, &cert)?;
    std::fs::write(&key_p, &key)?;
    std::fs::write(&names_p, names.join("\n"))?;
    Ok((cert, key))
}

// ring builds on every target without extra tools; post-quantum key exchange is
// not needed for a page on the local network.
#[allow(deprecated)]
pub fn server_config(cert: Vec<u8>, key: Vec<u8>) -> anyhow::Result<Arc<rustls::ServerConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert)], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))?;
    Ok(Arc::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_keeps_and_renews() {
        let dir = std::env::temp_dir().join(format!("zapcast-web-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a: IpAddr = "192.168.1.10".parse().unwrap();
        let b: IpAddr = "10.0.0.7".parse().unwrap();
        let (c1, k1) = load_or_create(&dir, &[a]).unwrap();
        server_config(c1.clone(), k1).unwrap();
        let (c2, _) = load_or_create(&dir, &[a]).unwrap();
        assert_eq!(c1, c2, "same IPs keep the same certificate");
        let (c3, _) = load_or_create(&dir, &[a, b]).unwrap();
        assert_ne!(c1, c3, "a new IP makes a new certificate");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
