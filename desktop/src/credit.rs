use serde::Deserialize;
use std::{io, sync::LazyLock, time::Duration};

const API: &str = "https://api.unmineable.com/v4";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Balance(u64);

impl Balance {
    pub fn credit_since(self, before: Self) -> Option<Self> {
        (self > before).then(|| Self(self.0 - before.0))
    }
}

impl std::fmt::Display for Balance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let whole = self.0 / 1_000_000_000;
        let fraction = self.0 % 1_000_000_000;
        if fraction == 0 {
            return write!(f, "{whole}");
        }
        let fraction = format!("{fraction:09}");
        write!(f, "{whole},{}", fraction.trim_end_matches('0'))
    }
}

#[derive(Debug)]
pub struct Account {
    uuid: String,
    pub baseline: Balance,
}

impl Account {
    pub fn lookup(address: &str) -> io::Result<Self> {
        if !crate::miner::valid_address(address) {
            return Err(io::Error::other("La dirección SOL no es válida."));
        }
        let account: Address = fetch(&format!("{API}/address/{address}?coin=SOL"))?;
        if account.address != address || account.network != "SOL" || !valid_uuid(&account.uuid) {
            return Err(io::Error::other("unMineable devolvió otra cuenta o red."));
        }
        let baseline = stats(&account.uuid)?;
        Ok(Self {
            uuid: account.uuid,
            baseline,
        })
    }

    pub fn balance(&self) -> io::Result<Balance> {
        stats(&self.uuid)
    }
}

#[derive(Deserialize)]
struct Response<T> {
    success: bool,
    data: Option<T>,
}

#[derive(Deserialize)]
struct Address {
    address: String,
    network: String,
    uuid: String,
}

#[derive(Deserialize)]
struct Stats {
    coin: String,
    network: String,
    balance_mining: String,
}

fn stats(uuid: &str) -> io::Result<Balance> {
    let stats: Stats = fetch(&format!("{API}/account/{uuid}/stats"))?;
    if stats.coin != "SOL" || stats.network != "SOL" {
        return Err(io::Error::other(
            "El saldo devuelto no está en la red Solana.",
        ));
    }
    parse_balance(&stats.balance_mining)
        .ok_or_else(|| io::Error::other("unMineable devolvió un saldo SOL inválido."))
}

fn fetch<T: serde::de::DeserializeOwned>(url: &str) -> io::Result<T> {
    // A single agent pools HTTPS connections across lookups and credit checks.
    static HTTP: LazyLock<ureq::Agent> = LazyLock::new(|| {
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(10)))
            .user_agent("Quantus Metal")
            .build()
            .into()
    });
    let failed = |_| io::Error::other("No se pudo consultar el saldo en unMineable.");
    let mut reply = HTTP
        .get(url)
        .header("Cache-Control", "no-cache")
        .call()
        .map_err(failed)?;
    if !reply.status().is_success() {
        return Err(io::Error::other("Respuesta inesperada de unMineable."));
    }
    let bytes = reply
        .body_mut()
        .with_config()
        .limit(1_048_576)
        .read_to_vec()
        .map_err(failed)?;
    let response: Response<T> = serde_json::from_slice(&bytes)?;
    response
        .data
        .filter(|_| response.success)
        .ok_or_else(|| io::Error::other("unMineable no devolvió datos de la cuenta."))
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn parse_balance(value: &str) -> Option<Balance> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty() || !whole.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 9 || !fraction.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let whole: u64 = whole.parse().ok()?;
    let remainder = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u64>().ok()? * 10_u64.pow(9 - fraction.len() as u32)
    };
    Some(Balance(
        whole.checked_mul(1_000_000_000)?.checked_add(remainder)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_sol_balances_in_exact_lamports() {
        let before = parse_balance("0.00000043").unwrap();
        let after = parse_balance("0.00000087").unwrap();
        assert_eq!(
            after.credit_since(before).unwrap().to_string(),
            "0,00000044"
        );
        assert_eq!(before.credit_since(before), None);
        assert_eq!(before.credit_since(after), None);
        assert_eq!(parse_balance("0.0000000001"), None);
    }
}
