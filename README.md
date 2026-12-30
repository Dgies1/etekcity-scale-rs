# etekcity-scale-rs

Read Etekcity smart fitness scales over Bluetooth LE, in Rust, and run it as
a Linux service that records every weigh-in.

This is a Rust port of the Python library
[`etekcity_esf551_ble`](https://github.com/ronnnnnnnnnnnnn/etekcity_esf551_ble)
by Ron Ben Yosef (version 0.8.9). The protocol knowledge — frame layouts,
the encrypted handshake, model detection and the body-composition formulas —
comes from that project; its test vectors (captured from real scales) are
ported here too and pass unchanged.

The repository has two crates:

| Crate | What it is |
|---|---|
| [`etekcity-scale`](crates/etekcity-scale) | The library: protocol parsing, model detection, body-composition math and a Bluetooth client ([btleplug](https://github.com/deviceplug/btleplug)). |
| [`etekcity-scaled`](crates/etekcity-scaled) | A service that reads one scale and writes each reading to a file, MQTT (with Home Assistant discovery) and the systemd journal. |

## Supported scales

| Model | How readings arrive | Measures | Tested on hardware |
|---|---|---|---|
| ESF-551, ESF-551 (Japan) | GATT notifications | weight, impedance | ✅ ESF-551 |
| ESF-24, ESF-17, ESF-18 | GATT command/response | weight, impedance (50 and 500 kHz) | captured frames only |
| FIT-8S | advertisements (no connection) | weight, impedance | captured frames only |
| EFS-A591S (Apex HR) | encrypted GATT | weight, impedance, heart rate | captured frames only |
| EFS-C651 | encrypted GATT | weight, impedance | captured frames only |

"Captured frames only" means the port reproduces the upstream library
byte for byte on frames recorded from real scales, but nobody has run this
Rust code against that model yet. Reports welcome.

With a user profile (height, birthdate, sex), readings that include impedance
also get body composition: BMI, body fat, fat-free weight, subcutaneous and
visceral fat, body water, basal metabolic rate, skeletal muscle, muscle and
bone mass, protein, metabolic age, and (for most models) scores — computed
the way the VeSync app does.

## Install the service

Requirements: Linux with BlueZ, and for building, Rust 1.85+ and the D-Bus
headers.

```sh
sudo apt install bluez libdbus-1-dev pkg-config
cargo build --release
sudo install -m 0755 target/release/etekcity-scaled /usr/local/bin/
```

Find your scale (step on it first: it only advertises while awake):

```sh
etekcity-scaled scan
# D0:5C:00:xx:xx:xx  Etekcity Smart Fitness Scale  [ESF-551, -76 dBm]
```

Configure it, starting from the [example](packaging/config.example.toml):

```sh
sudo install -d /etc/etekcity-scaled
sudo install -m 0600 packaging/config.example.toml /etc/etekcity-scaled/config.toml
sudoedit /etc/etekcity-scaled/config.toml
sudo etekcity-scaled check-config -c /etc/etekcity-scaled/config.toml
```

Install and start the systemd unit:

```sh
sudo install -D -m 0644 packaging/etekcity-scaled.sysusers /etc/sysusers.d/etekcity-scaled.conf
sudo systemd-sysusers
sudo install -m 0644 packaging/etekcity-scaled.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now etekcity-scaled
journalctl -u etekcity-scaled -f
```

The unit runs the service as an unprivileged system user, `etekcity-scaled`,
in a tight sandbox. The configuration stays root-only and is handed over as
a systemd credential. Readings files must go under `/var/lib/etekcity-scaled`.

To try it without installing: `cargo run -p etekcity-scaled -- -v run -c my-config.toml`.

## Outputs

**Journal.** One line per reading, such as
`Reading: 79.72 kg (175.8 lb), impedance 537 ohm`, with structured fields
(`WEIGHT_KG`, `IMPEDANCE`, `READING` with the full JSON, ...) for
`journalctl -o json`. Outside systemd the log goes to standard error.

**File.** JSON lines (default) or CSV with a header row. Each reading:

```json
{"timestamp":"2026-12-30T02:48:14.815966148+00:00","address":"D0:5C:00:xx:xx:xx","name":"Etekcity Smart Fitness Scale","model":"ESF-551","hw_version":"1.0.00","sw_version":"R0010V1004","display_unit":"lb","weight_kg":79.72,"weight_lb":175.75,"impedance":537}
```

Body metrics are added as more keys (`body_fat_percentage`, ...) when a user
profile is set.

**Someone else on the scale.** The scale can't tell people apart, so with a
`[filter]` section the service compares each reading with the average of
your counted readings over the past week. One more than `max_deviation` away
(say 10 lb) is saved with `"counted": false` and kept out of the dashboard's
charts and stats and out of MQTT. The first reading, and the first after a
60-day gap, always counts. The dashboard's table shows set-aside readings and
can flip any reading between yours and not; those choices are kept in
`readings.overrides.json` next to the readings file, which is never
rewritten.

**Alexa.** With an `[alexa]` section and the private skill in
[packaging/alexa](packaging/alexa), you can ask "Alexa, ask scale buddy what
was my last weigh-in", "... how am I doing", "... how far am I from my goal",
"... what's my body fat" or "... give me a tip". The service writes the
answers itself, from counted readings, in the Echo's time zone: progress uses
the 7-day average, the goal estimate uses the trend of the last four weeks,
and tips mix notes about your own trend with general habits (not medical
advice).

Alexa calls in from Amazon's cloud, so the endpoint has to be reachable from
the internet. It listens on its own port (127.0.0.1:8081), serves nothing but
`/alexa`, and needs the token. With Tailscale, Funnel publishes just that
port: `sudo tailscale funnel --bg --https=8443 http://127.0.0.1:8081`.

Amazon no longer hosts new skills' code (since December 2026), so the skill
runs as an AWS Lambda function in your own account (the free tier covers it):

1. In the Alexa developer console, create a custom skill with your own
   hosting, and paste `interaction-model.json` into Build, Interaction
   Model, JSON Editor. Save and build.
2. Fill in `SCALE_URL`, `SCALE_TOKEN` and `SKILL_ID` in `lambda/index.js`,
   then in `lambda/` run
   `npm install --omit=dev && zip -r ../skill.zip index.js package.json node_modules`.
3. In AWS Lambda, in us-east-1 (N. Virginia) for North America, create a
   Node.js function, upload `skill.zip`, and add an Alexa Skills Kit trigger
   with your skill ID.
4. Back in the Alexa console, set Build, Endpoint to the function's ARN,
   as the default and for North America (a skill with only a default
   endpoint is never called), then turn on testing for Development in the
   Test tab. Pick a distinctive invocation name: "my scale" never reached
   the skill, while "scale buddy" works.

The skill stays private to your Amazon account.

**MQTT.** For a scale at `AA:BB:CC:DD:EE:FF` with the default prefix:

| Topic | Content |
|---|---|
| `etekcity_scale/etekcity_aabbccddeeff/state` | the latest reading, same JSON as the file (retained) |
| `etekcity_scale/etekcity_aabbccddeeff/availability` | `online` / `offline` (last will) |
| `homeassistant/sensor/etekcity_aabbccddeeff/<key>/config` | Home Assistant discovery |

Home Assistant shows the scale as one device with a sensor per value the
model measures. TLS connections to the broker are not supported yet.

**Dashboard.** With a `[dashboard]` section the service serves a web page:
the latest weight, the change over the chosen range, the 7-day average, the
weight trend with an optional goal line, body fat, muscle and water charts,
and a table of every reading, in light or dark mode and in kg or lb. It reads
its history from the JSON-lines readings file, so `[output.file]` must be
set with `format = "jsonl"`.

It listens on `127.0.0.1:8080` by default, so only this machine can reach
it. To open it from your phone or laptop, put a reverse proxy in front;
[packaging/Caddyfile.example](packaging/Caddyfile.example) serves it as
`https://scale.home.arpa` with Caddy's own certificate and answers only the
local network:

```sh
sudo apt install caddy
sudo install -m 0644 packaging/Caddyfile.example /etc/caddy/Caddyfile
sudo systemctl reload caddy
```

Then make the name resolve to this machine (a DNS entry on your router, or
the hosts file on each device) and trust Caddy's root certificate on each
device once, as the Caddyfile describes. On Tailscale, the example also
shows how to use the machine's `.ts.net` name instead, which gets a real
certificate and works on every device in your tailnet. Alternatively, set
`listen = "0.0.0.0:8080"` to serve plain HTTP on the network directly.

## Use the library

```toml
[dependencies]
etekcity-scale = { git = "https://github.com/Dgies1/etekcity-scale-rs" }
tokio = { version = "1", features = ["full"] }
```

```rust
use etekcity_scale::client::{ClientConfig, ScaleClient};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = ScaleClient::new(ClientConfig::new("AA:BB:CC:DD:EE:FF"))?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(client.run(tx));
    while let Some(reading) = rx.recv().await {
        println!("{}: {:?}", reading.model, reading.data.measurements);
    }
    Ok(())
}
```

Without the default `ble` feature the crate is pure protocol code (no
Bluetooth or D-Bus dependency): parse frames, detect models and compute body
metrics yourself. The session logic for each model is a plain state machine
(`handler` module) — notifications in, writes and readings out — so another
transport can drive it.

## Development

```sh
cargo test --workspace                          # needs libdbus-1-dev
cargo test -p etekcity-scale --no-default-features   # protocol only
cargo clippy --workspace --all-targets
```

Most tests are ports of the upstream suite and use frames captured from real
scales, including the encrypted handshake (key derivation, the verify frame
and the unit command must match the captures byte for byte) and body metrics
that must equal what the VeSync app displayed.

## License

MIT, like the library it is ported from. See [LICENSE](LICENSE).

Not affiliated with Etekcity or VeSync.
