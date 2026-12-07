use crate::config::MacDirectDns;
use anyhow::{Context as _, Result, bail, ensure};
use serde_yaml_ng::{Mapping, Value};
use std::net::{IpAddr, SocketAddr};

pub(super) fn apply_mac_direct_dns(
    config: &mut Mapping,
    preferences: &MacDirectDns,
    has_direct_apps: bool,
) -> Result<()> {
    let use_for_direct = preferences.use_for_direct && has_direct_apps;
    if preferences.domains.is_empty() && !use_for_direct {
        return Ok(());
    }

    let direct_nameservers = preferences
        .nameserver
        .split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '，' | '、'))
        .filter(|entry| !entry.is_empty())
        .map(|entry| parse_nameserver(entry).map(|address| Value::String(format!("udp://{address}#DIRECT"))))
        .collect::<Result<Vec<_>>>()?;
    ensure!(!direct_nameservers.is_empty(), "请填写直连 DNS 服务器 IP 地址");
    let dns = config
        .get_mut("dns")
        .and_then(Value::as_mapping_mut)
        .filter(|dns| dns.get("enable").and_then(Value::as_bool) == Some(true));
    let Some(dns) = dns else {
        ensure!(preferences.domains.is_empty(), "请先启用 Mihomo DNS，再配置直连 DNS");
        return Ok(());
    };

    if !preferences.domains.is_empty() {
        let mut domains = Vec::new();
        for domain in &preferences.domains {
            let domain = normalize_domain(domain)?;
            if !domains.contains(&domain) {
                domains.push(domain);
            }
        }

        exclude_fake_ip(dns, &domains)?;
        let original_policy = dns.remove("nameserver-policy");
        let mut policy = Mapping::new();
        let resolver = match direct_nameservers.as_slice() {
            [nameserver] => nameserver.clone(),
            _ => Value::Sequence(direct_nameservers.clone()),
        };
        for domain in &domains {
            policy.insert(domain.clone().into(), resolver.clone());
        }
        if let Some(original_policy) = original_policy.filter(|value| !value.is_null()) {
            for (key, value) in original_policy.as_mapping().context("nameserver-policy 必须是映射")? {
                let key = key.as_str().context("nameserver-policy 的键必须是字符串")?;
                if key.contains(':') {
                    // The comma-delimited members of geosite and rule-set keys are set names.
                    policy.insert(key.into(), value.clone());
                } else {
                    let remaining = key
                        .split(',')
                        .filter(|member| !domains.contains(&member.trim_end_matches('.').to_ascii_lowercase()))
                        .collect::<Vec<_>>()
                        .join(",");
                    if !remaining.is_empty() {
                        policy.insert(remaining.into(), value.clone());
                    }
                }
            }
        }
        dns.insert("nameserver-policy".into(), policy.into());
    }

    if use_for_direct {
        dns.insert("direct-nameserver".into(), direct_nameservers.into());
        dns.insert("direct-nameserver-follow-policy".into(), false.into());
    }
    Ok(())
}

fn parse_nameserver(input: &str) -> Result<SocketAddr> {
    if let Ok(ip) = input.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, 53));
    }
    let address = input.parse::<SocketAddr>().context("直连 DNS 需要 IP 地址，可附端口")?;
    ensure!(address.port() != 0, "直连 DNS 端口必须大于 0");
    Ok(address)
}

fn normalize_domain(input: &str) -> Result<String> {
    let name = input.trim().trim_end_matches('.');
    ensure!(
        name.len() <= 253
            && name.parse::<IpAddr>().is_err()
            && name.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }),
        "无效的直连 DNS 域名「{input}」"
    );
    Ok(name.to_ascii_lowercase())
}

fn exclude_fake_ip(dns: &mut Mapping, domains: &[String]) -> Result<()> {
    if dns.get("enhanced-mode").and_then(Value::as_str) != Some("fake-ip") {
        return Ok(());
    }

    let mode = dns
        .get("fake-ip-filter-mode")
        .and_then(Value::as_str)
        .unwrap_or("blacklist");
    let mut filter = match mode {
        "rule" => domains
            .iter()
            .map(|domain| Value::String(format!("DOMAIN,{domain},real-ip")))
            .collect::<Vec<_>>(),
        "blacklist" => domains.iter().cloned().map(Value::String).collect(),
        "whitelist" => bail!("Fake-IP 白名单模式无法追加域名排除，请改用黑名单或规则模式"),
        _ => bail!("不支持的 Fake-IP 过滤模式「{mode}」"),
    };
    if let Some(original) = dns.remove("fake-ip-filter").filter(|value| !value.is_null()) {
        for entry in original.as_sequence().context("fake-ip-filter 必须是列表")? {
            if !filter.contains(entry) {
                filter.push(entry.clone());
            }
        }
    }
    dns.insert("fake-ip-filter".into(), filter.into());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r"
dns:
  enable: true
  enhanced-mode: fake-ip
  nameserver: [9.9.9.9]
  fake-ip-filter: ['+.lan']
  nameserver-policy:
    'TEST.EXAMPLE,cached.example': 8.8.8.8
    other.example: 1.1.1.1
  direct-nameserver: [8.8.4.4]
";

    fn preferences() -> MacDirectDns {
        MacDirectDns {
            nameserver: "[2001:db8::53]:5353".into(),
            domains: vec!["Test.Example.".into(), "test.example".into()],
            use_for_direct: true,
        }
    }

    #[test]
    fn replaces_only_requested_domains_and_keeps_original_direct_resolver_without_apps() -> Result<()> {
        let mut config = serde_yaml_ng::from_str::<Mapping>(CONFIG)?;
        apply_mac_direct_dns(&mut config, &preferences(), false)?;

        let dns = &config["dns"];
        assert_eq!(
            dns["nameserver-policy"]["test.example"].as_str(),
            Some("udp://[2001:db8::53]:5353#DIRECT")
        );
        assert_eq!(dns["nameserver-policy"]["other.example"].as_str(), Some("1.1.1.1"));
        assert_eq!(dns["nameserver-policy"]["cached.example"].as_str(), Some("8.8.8.8"));
        assert!(dns["nameserver-policy"].get("TEST.EXAMPLE,cached.example").is_none());
        assert_eq!(
            dns["fake-ip-filter"],
            Value::from(vec![Value::from("test.example"), Value::from("+.lan")])
        );
        assert_eq!(dns["direct-nameserver"][0].as_str(), Some("8.8.4.4"));
        Ok(())
    }

    #[test]
    fn places_real_ip_rules_before_existing_filters_and_sets_direct_resolver() -> Result<()> {
        let mut config = serde_yaml_ng::from_str::<Mapping>(
            "dns: {enable: true, enhanced-mode: fake-ip, fake-ip-filter-mode: rule, fake-ip-filter: ['MATCH,fake-ip']}",
        )?;
        apply_mac_direct_dns(&mut config, &preferences(), true)?;

        let dns = &config["dns"];
        assert_eq!(dns["fake-ip-filter"][0].as_str(), Some("DOMAIN,test.example,real-ip"));
        assert_eq!(dns["fake-ip-filter"][1].as_str(), Some("MATCH,fake-ip"));
        assert_eq!(
            dns["direct-nameserver"][0].as_str(),
            Some("udp://[2001:db8::53]:5353#DIRECT")
        );
        assert_eq!(dns["direct-nameserver-follow-policy"].as_bool(), Some(false));
        Ok(())
    }

    #[test]
    fn configures_both_nameservers_for_domain_policy_and_direct_outbound() -> Result<()> {
        let mut config = serde_yaml_ng::from_str::<Mapping>(CONFIG)?;
        let mut preferences = preferences();
        preferences.nameserver = "223.5.5.5, 114.114.114.114".into();
        apply_mac_direct_dns(&mut config, &preferences, true)?;

        let expected = Value::from(vec![
            Value::from("udp://223.5.5.5:53#DIRECT"),
            Value::from("udp://114.114.114.114:53#DIRECT"),
        ]);
        assert_eq!(config["dns"]["nameserver-policy"]["test.example"], expected);
        assert_eq!(config["dns"]["direct-nameserver"], expected);

        preferences.nameserver = "223.5.5.5, 114.114.114.114#PROXY".into();
        let original = config.clone();
        assert!(apply_mac_direct_dns(&mut config, &preferences, true).is_err());
        assert_eq!(config, original);
        Ok(())
    }

    #[test]
    fn defers_direct_outbound_dns_until_dns_is_enabled() -> Result<()> {
        let mut config = serde_yaml_ng::from_str::<Mapping>("dns: {enable: false}")?;
        let mut preferences = preferences();
        let original = config.clone();
        assert!(apply_mac_direct_dns(&mut config, &preferences, true).is_err());
        preferences.domains.clear();
        apply_mac_direct_dns(&mut config, &preferences, true)?;
        assert_eq!(config, original);

        config["dns"]["enable"] = true.into();
        apply_mac_direct_dns(&mut config, &preferences, true)?;
        assert_eq!(
            config["dns"]["direct-nameserver"][0].as_str(),
            Some("udp://[2001:db8::53]:5353#DIRECT")
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_dns_input_and_preserves_whitelist_mode() -> Result<()> {
        let mut config = serde_yaml_ng::from_str::<Mapping>(
            "dns: {enable: true, enhanced-mode: fake-ip, fake-ip-filter-mode: whitelist}",
        )?;
        let original = config.clone();
        assert!(apply_mac_direct_dns(&mut config, &preferences(), true).is_err());
        assert_eq!(config, original);
        assert!(normalize_domain("test.example,real-ip").is_err());
        assert!(parse_nameserver("1.1.1.1#PROXY").is_err());
        Ok(())
    }
}
