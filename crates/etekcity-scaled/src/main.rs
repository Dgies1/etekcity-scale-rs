//! `etekcity-scaled`: reads an Etekcity smart scale over Bluetooth and sends
//! each reading to a file, MQTT (with Home Assistant discovery) and the
//! systemd journal, and serves a web dashboard of the history.

mod alexa;
mod config;
mod dashboard;
mod file_output;
mod history;
mod mqtt_output;
mod record;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Local;
use clap::{Parser, Subcommand};
use etekcity_scale::client::{ScaleClient, scan};
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::config::Config;
use crate::file_output::FileWriter;
use crate::mqtt_output::MqttPublisher;
use crate::record::Record;

const DEFAULT_CONFIG: &str = "/etc/etekcity-scaled/config.toml";

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Log more detail (repeat for protocol-level traces).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Read the scale and deliver readings until stopped.
    Run {
        /// Configuration file.
        #[arg(short, long, env = "ETEKCITY_SCALED_CONFIG", default_value = DEFAULT_CONFIG)]
        config: PathBuf,
    },
    /// List nearby Etekcity scales (step on the scale first to wake it).
    Scan {
        /// How long to scan, in seconds.
        #[arg(short, long, default_value_t = 15)]
        seconds: u64,
        /// Bluetooth adapter, such as hci0.
        #[arg(short, long)]
        adapter: Option<String>,
    },
    /// Check a configuration file and print what it sets.
    CheckConfig {
        /// Configuration file.
        #[arg(short, long, env = "ETEKCITY_SCALED_CONFIG", default_value = DEFAULT_CONFIG)]
        config: PathBuf,
    },
}

fn init_logging(verbose: u8) {
    let default = match verbose {
        0 => "info",
        1 => "info,etekcity_scale=debug,etekcity_scaled=debug",
        _ => "debug,btleplug=info,bluez_async=info,rumqttc=info",
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    // Under systemd, log to the journal natively (with structured fields);
    // otherwise to standard error.
    let journal = stderr_is_journal()
        .then(|| tracing_journald::layer().ok())
        .flatten();
    let registry = tracing_subscriber::registry().with(filter);
    match journal {
        Some(layer) => registry
            .with(layer.with_syslog_identifier("etekcity-scaled".into()))
            .init(),
        None => registry
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init(),
    }
}

/// True when standard error is connected to the journal. systemd sets
/// `JOURNAL_STREAM` to the device and inode of that stream; child processes
/// inherit the variable even when their stderr goes elsewhere, so the
/// numbers must match stderr itself.
#[cfg(unix)]
fn stderr_is_journal() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(value) = std::env::var_os("JOURNAL_STREAM") else {
        return false;
    };
    let Some((dev, ino)) = value.to_str().and_then(|s| s.split_once(':')) else {
        return false;
    };
    let Ok(meta) = std::fs::metadata("/proc/self/fd/2") else {
        return false;
    };
    dev.parse::<u64>().ok() == Some(meta.dev()) && ino.parse::<u64>().ok() == Some(meta.ino())
}

#[cfg(not(unix))]
fn stderr_is_journal() -> bool {
    false
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match cli.command {
        Command::Run { config } => run(Config::load(&config)?).await,
        Command::Scan { seconds, adapter } => scan_command(adapter.as_deref(), seconds).await,
        Command::CheckConfig { config } => {
            let cfg = Config::load(&config)?;
            println!("{cfg:#?}");
            println!("\n{} is valid.", config.display());
            Ok(())
        }
    }
}

async fn scan_command(adapter: Option<&str>, seconds: u64) -> Result<()> {
    eprintln!("Scanning for {seconds} s; step on the scale to wake it...");
    let devices = scan(adapter, Duration::from_secs(seconds)).await?;
    if devices.is_empty() {
        println!("No Etekcity scales found.");
        return Ok(());
    }
    for d in devices {
        let model = d
            .model
            .map_or("unknown model (set it in the configuration)".to_owned(), |m| {
                m.to_string()
            });
        let rssi = d.rssi.map_or(String::new(), |r| format!(", {r} dBm"));
        println!(
            "{}  {}  [{model}{rssi}]",
            d.address,
            d.name.as_deref().unwrap_or("(no name)")
        );
    }
    Ok(())
}

async fn run(cfg: Config) -> Result<()> {
    let file = cfg.file.as_ref().map(FileWriter::new);
    let mqtt = cfg
        .mqtt
        .as_ref()
        .map(|m| MqttPublisher::start(m, &cfg.client.address, cfg.client.model, cfg.user.is_some()));

    let dashboard = match (&cfg.dashboard, &cfg.file) {
        (Some(d), Some(f)) => Some(dashboard::start(d.clone(), f.path.clone()).await?),
        _ => None,
    };

    let alexa = match (&cfg.alexa, &cfg.file) {
        (Some(a), Some(f)) => Some(alexa::start(a.clone(), f.path.clone()).await?),
        _ => None,
    };

    let client = ScaleClient::new(cfg.client.clone())?;
    let (tx, mut rx) = mpsc::channel(16);
    let mut client_task = tokio::spawn(client.run(tx));
    let mut shutdown = Box::pin(shutdown_signal());

    tracing::info!(
        "etekcity-scaled {} started for scale {} (outputs: {})",
        env!("CARGO_PKG_VERSION"),
        cfg.client.address,
        outputs(&cfg)
    );

    let result = loop {
        tokio::select! {
            reading = rx.recv() => {
                let Some(reading) = reading else { continue };
                let mut record = Record::new(reading, cfg.user.as_ref(), Local::now());
                record.verdict = judge(&cfg, &record).await;
                deliver(&cfg, &record, file.as_ref(), mqtt.as_ref()).await;
            }
            result = &mut client_task => {
                break match result {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(e)) => Err(anyhow::Error::new(e).context("the Bluetooth client stopped")),
                    Err(e) => Err(anyhow::Error::new(e).context("the Bluetooth client crashed")),
                };
            }
            () = &mut shutdown => {
                tracing::info!("Shutting down");
                client_task.abort();
                break Ok(());
            }
        }
    };
    if let Some(mqtt) = &mqtt {
        mqtt.shutdown().await;
    }
    for server in [dashboard, alexa].into_iter().flatten() {
        server.abort();
    }
    result
}

fn outputs(cfg: &Config) -> String {
    let mut names = Vec::new();
    if let Some(f) = &cfg.file {
        names.push(format!("file {}", f.path.display()));
    }
    if let Some(m) = &cfg.mqtt {
        names.push(format!("MQTT {}:{}", m.host, m.port));
    }
    if cfg.journal.enabled {
        names.push("journal".to_owned());
    }
    if let Some(d) = &cfg.dashboard {
        names.push(format!("dashboard {}", d.listen));
    }
    if let Some(a) = &cfg.alexa {
        names.push(format!("Alexa {}", a.listen));
    }
    if let Some(f) = &cfg.filter {
        names.push(format!("filter ±{:.1} lb", f.max_deviation_kg / 0.453_592_37));
    }
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// Apply the filter, if it is on. If the history cannot be read, the reading
/// counts: losing a real reading is worse than keeping a stray one, which can
/// still be set aside from the dashboard.
async fn judge(cfg: &Config, record: &Record) -> Option<history::Verdict> {
    let (filter, file) = (cfg.filter?, cfg.file.as_ref()?);
    let readings = history::load_readings(&file.path).await;
    let overrides = history::load_overrides(&history::overrides_path(&file.path)).await;
    let (readings, overrides) = match (readings, overrides) {
        (Ok(r), Ok(o)) => (r, o),
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!("Filter could not read the history, so this reading counts: {e:#}");
            return Some(history::Verdict {
                counted: true,
                reference_kg: None,
            });
        }
    };
    Some(history::classify(
        &readings,
        &overrides,
        record.timestamp.fixed_offset(),
        record.reading.data.measurements.weight_kg,
        filter.max_deviation_kg,
    ))
}

async fn deliver(cfg: &Config, record: &Record, file: Option<&FileWriter>, mqtt: Option<&MqttPublisher>) {
    if cfg.journal.enabled {
        let m = &record.reading.data.measurements;
        tracing::info!(
            weight_kg = m.weight_kg,
            impedance = m.impedance,
            heart_rate = m.heart_rate,
            body_fat_percentage = record.metrics.get("body_fat_percentage").map(|v| v.as_f64()),
            model = record.reading.model.as_str(),
            counted = record.counted(),
            reading = %serde_json::Value::Object(record.to_json()),
            "Reading: {}{}",
            record.summary(),
            set_aside_note(record)
        );
    }
    if let Some(file) = file {
        if let Err(e) = file.write(record).await {
            tracing::error!("Could not write reading to file: {e:#}");
        }
    }
    // Home Assistant tracks the user, so someone else's reading stays out.
    if let Some(mqtt) = mqtt.filter(|_| record.counted()) {
        if let Err(e) = mqtt.publish(record).await.context("MQTT publish") {
            tracing::error!("Could not publish reading: {e:#}");
        }
    }
}

fn set_aside_note(record: &Record) -> String {
    match record.verdict {
        Some(v) if !v.counted => {
            let r = v.reference_kg.unwrap_or_default();
            let diff = record.reading.data.measurements.weight_kg - r;
            format!(
                " (not counted: {:+.1} lb from the 7-day average of {:.1} lb; probably someone else)",
                diff / 0.453_592_37,
                r / 0.453_592_37
            )
        }
        _ => String::new(),
    }
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("can install a SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}
