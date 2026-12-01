//! Hosts-file management (§7): a managed block between marker comments in
//! `hosts`, applied and withdrawn atomically. Pure functions over the file
//! content so the policy is unit-testable without root.

use std::path::Path;

pub const BEGIN: &str = "# BEGIN hourglass blocker";
pub const END: &str = "# END hourglass blocker";

#[derive(Debug, thiserror::Error)]
pub enum HostsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("managed block not terminated (missing {END})")]
    UnterminatedBlock,
}

/// Replace the managed block's contents with `lines` (one host per line).
/// Content outside the markers is untouched; idempotent. A block with no
/// hosts is still written (comment only) so enable/empty stays distinguishable
/// from never-enabled.
pub fn apply(content: &str, hosts: &[String]) -> Result<String, HostsError> {
    let mut out = String::new();
    let mut inside = false;
    let mut block_seen = false;
    for line in content.lines() {
        if line.trim() == BEGIN {
            block_seen = true;
            inside = true;
            out.push_str(BEGIN);
            out.push('\n');
            for host in hosts {
                // 127.0.0.1 + IPv6 loopback, matching how typical blockers do it.
                out.push_str(&format!("127.0.0.1 {host}\n::1 {host}\n"));
            }
            continue;
        }
        if line.trim() == END {
            if !inside {
                return Err(HostsError::UnterminatedBlock);
            }
            inside = false;
            out.push_str(END);
            out.push('\n');
            continue;
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if inside {
        return Err(HostsError::UnterminatedBlock);
    }
    if !block_seen {
        // Fresh file: append the block at the end.
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(BEGIN);
        out.push('\n');
        for host in hosts {
            out.push_str(&format!("127.0.0.1 {host}\n::1 {host}\n"));
        }
        out.push_str(END);
        out.push('\n');
    }
    Ok(out)
}

/// Withdraw blocking entirely: remove the managed block (keep everything else).
pub fn clear(content: &str) -> Result<String, HostsError> {
    let mut out = String::new();
    let mut inside = false;
    for line in content.lines() {
        if line.trim() == BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == END {
            if !inside {
                return Err(HostsError::UnterminatedBlock);
            }
            inside = false;
            continue;
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if inside {
        return Err(HostsError::UnterminatedBlock);
    }
    Ok(out)
}

/// Sites from BlockerConfig rules → hostnames for the `hosts` file. DNS can't
/// express substring semantics, so a bare keyword blocks the literal host,
/// and URL rules are stripped to host. Full §7 URL matching remains the
/// browser adapter's job; this is the DNS-level fallback the spec allows the
/// platform adapter to choose.
pub fn rule_hosts(sites: &[String]) -> Vec<String> {
    let mut hosts = Vec::new();
    for rule in sites {
        let r = rule.strip_prefix('*').unwrap_or(rule);
        let host = r
            .strip_prefix("http://")
            .or_else(|| r.strip_prefix("https://"))
            .unwrap_or(r);
        let host = host.split('/').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host);
        if !host.is_empty() && !hosts.contains(&host.to_string()) {
            hosts.push(host.to_string());
        }
    }
    hosts
}

/// Apply/clear on disk, atomically (tmp + rename).
pub fn write_file(path: &Path, content: &str) -> Result<(), HostsError> {
    let tmp = path.with_extension("hosts.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_and_clears_managed_block() {
        let base = "127.0.0.1 localhost\n::1 localhost\n";
        let with_block = apply(base, &["facebook.com".into()]).unwrap();
        assert!(with_block.contains("127.0.0.1 facebook.com"));
        assert!(with_block.starts_with("127.0.0.1 localhost"));

        // Idempotent re-apply on already-blocked content.
        let again = apply(&with_block, &["facebook.com".into()]).unwrap();
        assert_eq!(again, with_block);

        let cleared = clear(&with_block).unwrap();
        assert_eq!(cleared, base);
        assert!(!cleared.contains(BEGIN));
    }

    #[test]
    fn replacing_block_updates_hosts() {
        let with_block = apply("", &["a.com".into(), "b.com".into()]).unwrap();
        let updated = apply(&with_block, &["c.com".into()]).unwrap();
        assert!(!updated.contains("a.com"));
        assert!(updated.contains("127.0.0.1 c.com"));
    }

    #[test]
    fn unterminated_block_is_an_error() {
        assert!(apply(&format!("{BEGIN}\n127.0.0.1 x\n"), &[]).is_err());
        assert!(clear("hello\n").unwrap() == "hello\n");
    }

    #[test]
    fn rule_hosts_normalizes_urls() {
        let hosts = rule_hosts(&[
            "facebook".into(),
            "*https://www.instagram.com".into(),
            "https://x.com/path:8".into(),
            "plain.org".into(),
        ]);
        assert_eq!(hosts, ["facebook", "www.instagram.com", "x.com", "plain.org"]);
    }
}
