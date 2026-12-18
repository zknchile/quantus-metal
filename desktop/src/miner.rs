use serde::Deserialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

const EXECUTABLE: &str = "quantus-miner";
pub const ENDPOINT: &str = "quantus.unmineable.com:3333";
pub const BENCHMARK_SECONDS: &str = "30";
pub const GPU_BATCH_SIZE: &str = "2000000";

#[derive(Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub directory: PathBuf,
}

impl Paths {
    pub fn new(root: PathBuf) -> Self {
        Self {
            directory: root.join("target/quantus"),
            root,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn installed(home: &Path) -> Self {
        Self {
            root: home.to_owned(),
            directory: home.join("Library/Application Support/Quantus Metal"),
        }
    }

    fn log_path(&self, activity: Activity) -> PathBuf {
        self.directory.join(match activity {
            Activity::Benchmark => "desktop-benchmark.log",
            Activity::Pool => "desktop-pool.log",
        })
    }

    pub fn address(&self) -> String {
        if let Ok(saved) = fs::read_to_string(self.directory.join("sol-address.txt"))
            && valid_address(saved.trim())
        {
            return saved.trim().to_owned();
        }
        [
            self.directory.join("new-sol-2m-verification.json"),
            self.root
                .join("target/mining/unmineable-first-sol-verification.json"),
        ]
        .iter()
        .find_map(|file| {
            let source = fs::read(file).ok()?;
            let saved: SavedAddress = serde_json::from_slice(&source).ok()?;
            valid_address(&saved.address).then_some(saved.address)
        })
        .unwrap_or_default()
    }

    pub fn save_address(&self, address: &str) -> io::Result<()> {
        if !valid_address(address) {
            return Err(io::Error::other("La dirección SOL no es válida."));
        }
        fs::create_dir_all(&self.directory)?;
        fs::write(
            self.directory.join("sol-address.txt"),
            format!("{address}\n"),
        )
    }

    fn engine(&self) -> PathBuf {
        self.directory.join(EXECUTABLE)
    }

    pub fn log(&self, activity: Activity) -> Log {
        read_log(&self.log_path(activity))
    }

    pub fn inspect(&self) -> Snapshot {
        let started = Instant::now();
        let pool = self.log(Activity::Pool);
        let benchmark = self.log(Activity::Benchmark);
        Snapshot {
            started,
            processes: active_miners().map_err(|error| error.to_string()),
            pool,
            benchmark,
            engine_ready: self.engine().is_file(),
        }
    }

    pub fn launch(&self, activity: Activity, address: &str) -> io::Result<Managed> {
        let engine = self.engine();
        if !engine.is_file() {
            return Err(io::Error::other(
                "Instala el motor con scripts/setup-quantus.sh.",
            ));
        }
        let guard = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("desktop.lock"))?;
        guard
            .try_lock()
            .map_err(|_| io::Error::other("Otra ventana controla el minero."))?;
        if !active_miners()?.is_empty() {
            return Err(io::Error::other("Ya hay una ejecución activa de Metal."));
        }

        let mut command = Command::new(engine);
        match activity {
            Activity::Benchmark => {
                command.args(["benchmark", "--duration", BENCHMARK_SECONDS]);
            }
            Activity::Pool => {
                if !valid_address(address) {
                    return Err(io::Error::other(
                        "Introduce una dirección pública de Solana válida.",
                    ));
                }
                let user = format!("SOL:{address}.m1pro-metal");
                command.args(["pool", "--url", ENDPOINT, "--user", &user, "--pass", "x"]);
            }
        }
        // Explicit flags and environment pin the backend and prevent inherited
        // miner settings from enabling CUDA or changing benchmark parameters.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("MINER_") {
                command.env_remove(key);
            }
        }
        let started = Instant::now();
        let log = self.log_path(activity);
        let output = File::create(&log)?;
        let child = command
            .current_dir(&self.root)
            .args([
                "--cpu-workers",
                "0",
                "--gpu-devices",
                "1",
                "--gpu-batch-size",
                GPU_BATCH_SIZE,
            ])
            .env("WGPU_BACKEND", "metal")
            .env("RUST_LOG", "info")
            .env("RUST_LOG_STYLE", "never")
            .stdin(Stdio::null())
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::from(output))
            .spawn()?;
        let (stop, receiver) = mpsc::channel();
        let mut running = Running {
            child,
            _guard: guard,
        };
        let monitor = thread::Builder::new()
            .name("quantus-monitor".into())
            .spawn(move || running.monitor(receiver))?;
        Ok(Managed {
            monitor: Some(monitor),
            stop,
            activity,
            started,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Activity {
    Benchmark,
    Pool,
}

pub enum End {
    Exited(ExitStatus),
    Stopped,
}

pub struct Managed {
    monitor: Option<JoinHandle<io::Result<End>>>,
    stop: Sender<()>,
    pub activity: Activity,
    pub started: Instant,
}

impl Managed {
    pub fn ended(&mut self) -> Option<io::Result<End>> {
        self.monitor
            .as_ref()
            .filter(|monitor| monitor.is_finished())?;
        Some(self.join())
    }

    pub fn stop(&mut self) -> io::Result<End> {
        let _ = self.stop.send(());
        self.join()
    }

    fn join(&mut self) -> io::Result<End> {
        self.monitor
            .take()
            .ok_or_else(|| io::Error::other("La sesión ya terminó."))?
            .join()
            .map_err(|_| io::Error::other("Falló el monitor de Quantus."))?
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        if self.monitor.is_some() {
            let _ = self.stop();
        }
    }
}

struct Running {
    child: Child,
    _guard: File,
}

impl Running {
    fn monitor(&mut self, stop: Receiver<()>) -> io::Result<End> {
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(End::Exited(status));
            }
            match stop.recv_timeout(Duration::from_millis(100)) {
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => {
                    self.kill()?;
                    return Ok(End::Stopped);
                }
            }
        }
    }

    fn kill(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            if let Err(error) = self.child.kill()
                && self.child.try_wait()?.is_none()
            {
                return Err(error);
            }
            self.child.wait()?;
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

#[derive(Deserialize)]
struct SavedAddress {
    address: String,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Log {
    pub rate: Option<f64>,
    pub hashes: Option<u64>,
    pub accepted: u64,
    pub rejected: u64,
    pub recent: Vec<String>,
    pub updated: Option<SystemTime>,
}

pub struct Snapshot {
    pub started: Instant,
    pub processes: Result<Vec<u32>, String>,
    pub pool: Log,
    pub benchmark: Log,
    pub engine_ready: bool,
}

fn active_miners() -> io::Result<Vec<u32>> {
    let list = Command::new("/bin/ps")
        .args(["-axo", "pid=,comm="])
        .output()?;
    if !list.status.success() {
        return Err(io::Error::other(
            "No se pudo consultar la lista de procesos.",
        ));
    }
    Ok(String::from_utf8_lossy(&list.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, path) = line.trim().split_once(char::is_whitespace)?;
            let binary = Path::new(path.trim()).file_name()?.to_str()?;
            matches!(
                binary,
                EXECUTABLE | "quantus-miner-macos-aarch64" | "randomx-metal-probe"
            )
            .then_some(pid.parse().ok()?)
        })
        .collect())
}

pub fn valid_address(address: &str) -> bool {
    const BASE58: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    if !(32..=44).contains(&address.len()) {
        return false;
    }
    let mut bytes = [0_u8; 32];
    for character in address.bytes() {
        let Some(value) = BASE58.iter().position(|&digit| digit == character) else {
            return false;
        };
        let mut carry = value as u16;
        for byte in bytes.iter_mut().rev() {
            carry += u16::from(*byte) * 58;
            *byte = carry as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return false;
        }
    }
    address.bytes().take_while(|&byte| byte == b'1').count()
        == bytes.iter().take_while(|&&byte| byte == 0).count()
}

fn read_log(path: &Path) -> Log {
    let Ok(mut file) = File::open(path) else {
        return Log::default();
    };
    let Ok(metadata) = file.metadata() else {
        return Log::default();
    };
    let offset = metadata.len().saturating_sub(32_768);
    let _ = file.seek(SeekFrom::Start(offset));
    let mut bytes = Vec::new();
    if file.take(32_768).read_to_end(&mut bytes).is_err() {
        return Log::default();
    }
    let contents = String::from_utf8_lossy(&bytes);
    let mut parsed = parse_log(if offset == 0 {
        &contents
    } else {
        contents.split_once('\n').map_or("", |(_, tail)| tail)
    });
    parsed.updated = metadata.modified().ok();
    parsed
}

fn parse_log(contents: &str) -> Log {
    let mut log = Log::default();
    for line in contents.lines() {
        if let Some((speed, shares)) = line
            .split_once("speed: ")
            .and_then(|(_, value)| value.split_once(" | shares accepted "))
        {
            log.rate = hash_rate(speed).or(log.rate);
            if let Some((accepted, rejected)) = shares.split_once(" rejected ") {
                log.accepted = log.accepted.max(accepted.parse().unwrap_or_default());
                log.rejected = log.rejected.max(rejected.parse().unwrap_or_default());
            }
        }
        if let Some(count) = share_count(line, "accepted (") {
            log.accepted = log.accepted.max(count);
        }
        if let Some(count) = share_count(line, "rejected (") {
            log.rejected = log.rejected.max(count);
        }
        if let Some(total) = line.strip_prefix("Total hashes: ") {
            log.hashes = total.parse().ok();
        }
        let benchmark_rate = line.strip_prefix("Average rate: ").or_else(|| {
            let (_, rate) = line.strip_prefix("⏱")?.split_once(" - ")?;
            Some(rate)
        });
        log.rate = benchmark_rate.and_then(hash_rate).or(log.rate);
    }
    log.recent = contents
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(5)
        .map(str::to_owned)
        .collect();
    log.recent.reverse();
    log
}

fn share_count(line: &str, marker: &str) -> Option<u64> {
    line.split_once(marker)?.1.split_once('/')?.0.parse().ok()
}

fn hash_rate(rate: &str) -> Option<f64> {
    let value = rate.trim().strip_suffix("H/s")?.trim_end();
    let (number, scale) = match value.as_bytes().last()? {
        b'G' => (&value[..value.len() - 1], 1e9),
        b'M' => (&value[..value.len() - 1], 1e6),
        b'k' | b'K' => (&value[..value.len() - 1], 1e3),
        _ => (value, 1.0),
    };
    let rate = number.trim_end().parse::<f64>().ok()? * scale;
    (rate.is_finite() && rate >= 0.0).then_some(rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quantus_share_responses_and_report() {
        let log = parse_log(concat!(
            "[INFO miner_service::stratum] speed: 18.20 MH/s | shares accepted 0 rejected 0\n",
            "[INFO miner_service::stratum] accepted (1/1) job 3 (181 ms)\n",
            "[WARN miner_service::stratum] rejected (1/2) job 3: Low difficulty\n",
        ));
        assert_eq!((log.accepted, log.rejected), (1, 1));
        assert_eq!(log.rate, Some(18_200_000.0));
        assert_eq!(log.hashes, None);
    }

    #[test]
    fn parses_quantus_benchmark_summary() {
        let log = parse_log(concat!(
            "⏱️  1.0s - 900.00K H/s\n",
            "Total hashes: 387533141\n",
            "Average rate: 12.90M H/s\n",
        ));
        assert_eq!(log.rate, Some(12_900_000.0));
        assert_eq!(log.hashes, Some(387_533_141));
        assert_eq!(log.accepted, 0);
    }

    #[test]
    fn closing_dashboard_stops_and_reaps_its_worker() -> io::Result<()> {
        let guard = std::env::temp_dir().join(format!("quantus-exit-{}", std::process::id()));
        let mut worker = Running {
            child: Command::new("/bin/sleep").arg("10").spawn()?,
            _guard: File::create(&guard)?,
        };
        let started = Instant::now();
        let (stop, receiver) = mpsc::channel();
        let (confirmed, stopped) = mpsc::channel();
        let monitor = thread::spawn(move || {
            let end = worker.monitor(receiver)?;
            confirmed
                .send(matches!(end, End::Stopped) && worker.child.try_wait()?.is_some())
                .unwrap();
            Ok(end)
        });
        drop(Managed {
            monitor: Some(monitor),
            stop,
            activity: Activity::Benchmark,
            started,
        });
        fs::remove_file(guard)?;
        assert_eq!(stopped.try_recv(), Ok(true));
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn pool_continues_after_accepted_shares_until_stopped() -> io::Result<()> {
        let directory =
            std::env::temp_dir().join(format!("quantus-monitor-{}", std::process::id()));
        fs::create_dir(&directory)?;
        let log = directory.join("pool.log");
        let guard = File::create(directory.join("lock"))?;
        let child = Command::new("/bin/sh")
            .args([
                "-c",
                "printf 'accepted (1/1) job sample (10 ms)\\n'; exec /bin/sleep 10",
            ])
            .stdout(File::create(&log)?)
            .spawn()?;
        let mut running = Running {
            child,
            _guard: guard,
        };
        let (stop, receiver) = mpsc::channel();
        let started = Instant::now();
        let monitor = thread::spawn(move || running.monitor(receiver));
        let mut session = Managed {
            monitor: Some(monitor),
            stop,
            activity: Activity::Pool,
            started: started - Duration::from_secs(3600),
        };
        while read_log(&log).accepted == 0 && started.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(read_log(&log).accepted, 1);
        thread::sleep(Duration::from_millis(250));
        assert!(session.ended().is_none());
        assert!(matches!(session.stop()?, End::Stopped));
        fs::remove_dir_all(directory)?;
        assert!(started.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn address_accepts_public_keys_and_rejects_noncanonical_encodings() {
        assert!(valid_address("So11111111111111111111111111111111111111112"));
        assert!(!valid_address(
            "0o11111111111111111111111111111111111111112"
        ));
        assert!(!valid_address(&"1".repeat(33)));
    }
}
