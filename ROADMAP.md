# Binance HFT Bot — Option B Roadmap (Orange Pi RV2: 8 GB RAM, 1 TB NVMe)

> **Target Architecture:** Dedicated Feed-Handler + Local UDS IPC (`Option B`) with OS-level `systemd` service isolation on the **Orange Pi RV2 (8-core Ky X1 RISC-V, 8 GB LPDDR4, 1 TB NVMe)**.
>
> **Milestone:** `v0.2.0: Feed-Handler IPC & RV2 Appliance Separation`

---

## Architectural Principles

1. **Single-Device Edge Appliance:** Orange Pi RV2 executes live ingestion, feature extraction, ONNX inference, persistence, and order execution. The Fedora ROCm Workstation is used strictly for offline model training and heavy backtesting.
2. **Keep the HFT Hot Path In-Process & Zero-Copy:** Inside `binance-trader`, `Features -> dedicated tract-onnx thread -> Risk -> Execution` runs in one process without HTTP/JSON hops. Never place `tract-onnx` behind a REST sidecar.
3. **Separate Cold-Path, Lifecycle & Fault Domains via `systemd`:** Isolate feed ingestion, market recording, trading, daily backups, and Telegram ops into separate binaries and `systemd` units with explicit cgroup budgets (`Nice`, `MemoryMax`, `CPUQuota`, `IOSchedulingClass`).
4. **Option B — Dedicated Feed-Handler + Local IPC:** `binance-feed` is the single Binance WebSocket owner. It stamps each normalized `MarketEvent` into `FeedEnvelope { seq: u64, ingest_ts_ns: i64, event: MarketEvent }` and fans out length-prefixed binary frames (`u32 LE` + `postcard`/`bincode`) over a Unix Domain Socket (`/run/binance-hft/feed.sock`) using per-subscriber bounded non-blocking queues (`try_send` drop policy so slow readers never stall live feeds). This also enables deterministic historical replay (`binance-replay`).

---

## System Topology

```mermaid
graph LR
    WS["Binance WS (Spot + Futures)"] --> Feed["binance-feed\n(Nice=-5, MemoryMax=512M)"]
    Feed -->|"UDS /run/binance-hft/feed.sock\nFeedEnvelope (u32 LE + binary)"| Rec["binance-recorder\n(Nice=5, MemoryMax=1G)"]
    Feed -->|"UDS /run/binance-hft/feed.sock\nFeedEnvelope (u32 LE + binary)"| Trader["binance-trader\n(Nice=-5, MemoryMax=1G)"]
    Replay["binance-replay\n(Shadow Backtest CLI)"] -.->|"Test UDS Socket"| Trader
    Rec --> DB[("Daily SQLite WAL\ncrypto_YYYY_MM_DD.db")]
    Timer["binance-backup.timer\n(00:05 UTC, Nice=19, IO=idle)"] --> DB
    Trader -->|"HMAC REST"| Binance["Binance API / Mock Server"]
    Ops["binance-ops + binance-ctl\n(Nice=10, MemoryMax=256M)"] -.->|"/health, /stats, alerts"| Feed
    Ops -.->|"/health, /stats, alerts"| Rec
    Ops -.->|"/health, /stats, alerts"| Trader
```

---

## Hardware Allocation Target (8 GB RAM + 1 TB NVMe)

| Service / Component | Scheduling & Cgroup Cap | RAM Budget | NVMe Budget | Purpose |
| :--- | :--- | :--- | :--- | :--- |
| **`binance-feed.service`** | `Nice=-5`, `MemoryMax=512M` | 64–256 MB | — | Single Spot + Futures WS owner, JSON parse once, UDS fan-out, local `/health` & `/stats` |
| **`binance-trader.service`** | `Nice=-5`, `MemoryMax=1G` | 128–512 MB | <100 MB (models/logs) | UDS client + UserDataStream -> Indicators -> pinned `tract-onnx` OS thread -> Risk -> Execution |
| **`binance-recorder.service`** | `Nice=5`, `MemoryMax=1G` | 128–512 MB | 10–80 GB (hot/recent) | UDS client -> 50k `StorageWriteBuffer` -> dedicated `DbWriter` thread -> daily SQLite WAL partitions |
| **`binance-backup.timer` / `.service`** | `Nice=19`, `IOSchedulingClass=idle`, `CPUQuota=300%`, `MemoryMax=1G` | Burst only | Temp dump staging | Daily `00:05 UTC` idempotent dump -> `zstd -T4 -12` -> `rclone` for closed `crypto_YYYY_MM_DD.db` files |
| **`binance-ops.service` + `binance-ctl`** | `Nice=10`, `MemoryMax=256M` | 32–128 MB | — | Isolated Telegram bot (`teloxide`), health polling, trade/error alert forwarding, operator CLI |
| **Linux Page Cache + Safety Margin** | Kernel-managed | ~4.5+ GB | ~900+ GB | Hot SQLite mmap pages, OS buffers, and headroom |

---

## Milestones (`v0.2.0`)

### M1: Workspace Crate Hygiene, Unused Dependency Removal & Config Unification
> Tracking Issue: [#18](https://github.com/Pseudeus/binance-crypto-db/issues/18)

- [x] Remove unused `storage` dependency from `crates/market_data/Cargo.toml`.
- [x] Remove unused `polars` dependency from `crates/strategy/Cargo.toml`.
- [x] Decouple `strategy` from `market_data` by injecting a commission/account-info provider trait or initial snapshot instead of instantiating `BinanceClient::new()` inside `StrategyService`.
- [x] Replace `.unwrap()` calls in `SymbolState::new()` (`crates/strategy/src/services/strategy_service.rs`) with fallible `try_new() -> anyhow::Result<Self>`.
- [x] Fix binary name mismatch (`systemd/binance-trader.service` vs `[[bin]] name = "bot"` in `crates/executor/Cargo.toml`) and document `bot.toml` vs `.env` precedence.

### M2: Local IPC Protocol Crate (`crates/ipc`) over Unix Domain Sockets
> Tracking Issue: [#19](https://github.com/Pseudeus/binance-crypto-db/issues/19)

- [ ] Add `crates/ipc` workspace member defining `FeedEnvelope { seq: u64, ingest_ts_ns: i64, event: MarketEvent }`.
- [ ] Implement length-prefixed binary framing (`u32 LE` frame length + `postcard`/`bincode` payload, with max-frame-size guard).
- [ ] Implement `FeedServer` (`tokio::net::UnixListener`) with per-subscriber bounded `mpsc` queue (`try_send` drop policy + lag counter so slow readers never stall the feed).
- [ ] Implement `FeedClient` with exponential-backoff reconnect and monotonic sequence-gap detection (`expected_seq != envelope.seq`).
- [ ] Define a minimal `FeedTransport` trait so UDS can later be swapped for POSIX shared-memory ring buffer (`rkyv`/SHM) without rewriting consumers.
- [ ] Add unit, integration, and latency benchmark tests (p50/p99 round-trip latency, slow-reader isolation, reconnect).

### M3: Dedicated `binance-feed` Daemon (Single WS Owner -> UDS Fan-Out)
> Tracking Issue: [#20](https://github.com/Pseudeus/binance-crypto-db/issues/20)

- [ ] Create `binance-feed` binary owning `PublicStreamActor` and `FuturesStreamActor` (single Binance WS owner, single JSON parse).
- [ ] Stamp every normalized `MarketEvent` with monotonic `seq` and `ingest_ts_ns`, publishing over `/run/binance-hft/feed.sock` (configurable).
- [ ] Implement graceful shutdown (`SIGINT`/`SIGTERM`, clean socket unlink on startup/shutdown).
- [ ] Expose local `127.0.0.1` HTTP `/health` and `/stats` endpoints (WS state, msgs/sec, subscriber count, dropped frames per subscriber).

### M4: Dedicated `binance-recorder` Binary & Systemd Backup Timer Migration
> Tracking Issue: [#21](https://github.com/Pseudeus/binance-crypto-db/issues/21)

- [ ] Create `binance-recorder` binary subscribing to `binance-feed` via `crates/ipc` -> `StorageActor` (50k write buffers) -> dedicated `DbWriter` OS thread -> daily SQLite WAL partitions.
- [ ] Remove `BackupOneShotActor` spawning from `crates/storage/src/db.rs` and remove `crates/storage/src/actors/backup_actor.rs`.
- [ ] Make `utils/dump_db.sh` idempotent: scan `sqlitedata/current/` for all closed `crypto_YYYY_MM_DD.db` files strictly older than today UTC, dump, `zstd -T4 -12`, `rclone`, move to `.backup/`.
- [ ] Add `systemd/binance-backup.service` and `systemd/binance-backup.timer` (`OnCalendar=*-*-* 00:05:00`, `Persistent=true`, `Nice=19`, `IOSchedulingClass=idle`, `CPUQuota=300%`, `MemoryMax=1G`).

### M5: Dedicated `binance-trader` Hot-Path Binary & Pinned `tract-onnx` Thread
> Tracking Issue: [#22](https://github.com/Pseudeus/binance-crypto-db/issues/22)

- [ ] Refactor `crates/executor` binary into lean `binance-trader` consuming `FeedEnvelope` from `crates/ipc` + `UserStreamActor` for private fills/balances.
- [ ] Keep `Features -> Inference -> Risk -> Execution` strictly in-process (zero-copy).
- [ ] Offload synchronous `InferenceEngine::predict()` onto a dedicated OS thread via bounded channel (same pattern as `DbWriter`) so LSTM/GRU models never block Tokio async workers.
- [ ] Remove `TelegramService` from `binance-trader`; expose local `/health`, `/stats`, and a lightweight trade-alert/notification channel for `binance-ops`.

### M6: Ops Control Plane (`binance-ops`, `binance-ctl`) & Hardened RV2 Systemd Packaging
> Tracking Issue: [#23](https://github.com/Pseudeus/binance-crypto-db/issues/23)

- [ ] Move `TelegramService` (`teloxide`) into isolated `binance-ops` binary (polls local `/health`/`/stats` + forwards trade/error alerts; no startup panics in feed/recorder/trader).
- [ ] Create `scripts/binance-ctl` CLI: `status`, `restart [all|feed|recorder|trader|ops]`, `logs`, `backup`, `rollback`.
- [ ] Add hardened `systemd/` units (`binance-feed.service`, `binance-recorder.service`, `binance-trader.service`, `binance-ops.service`) with `Nice`, `MemoryMax`, `CPUQuota`, `NoNewPrivileges`, and `ProtectSystem=full`.
- [ ] Provide an idempotent RV2 install/deploy script.

### M7: Deterministic Replay Harness (`binance-replay`) for Shadow Backtesting
> Tracking Issue: [#24](https://github.com/Pseudeus/binance-crypto-db/issues/24)

- [ ] Build `binance-replay` CLI reading recorded `crypto_YYYY_MM_DD.db` partitions ordered by timestamp and streaming `FeedEnvelope` frames over a test UDS socket into `binance-trader` (paired with `test/mock_server.py`).
- [ ] Support `--speed 1x|10x|max` pacing modes.
- [ ] Report summary metrics: events replayed, sequence gaps, p50/p99 tick-to-signal latency, and simulated fills.

---

## Quant / ML Roadmap (Post-Separation)

Tracked independently after the `v0.2.0` appliance separation provides uninterrupted data capture and deterministic replay:

- **Sequence Models:** Transition from FFN to **LSTM/GRU** or lightweight **Transformer** for time-series memory (exported as ONNX from the Fedora ROCm Workstation to `tract-onnx` on RV2).
- **Triple Barrier Labeling:** Replace simple next-close targets with Take Profit / Stop Loss / Time Horizon barriers on historical SQLite dumps.
- **Market Context Features:** Rolling BTC Beta, sector indices, and cyclical Sin/Cos time encodings (Hour/Day liquidity sessions).
- **Multi-Horizon Heads:** Joint output heads for short- and medium-horizon signals (e.g., 1m, 5m, 1h).
- **Observability UI:** Optional lightweight TUI or read-only local web dashboard consuming `/health`, `/stats`, and `binance-trader` metrics.
