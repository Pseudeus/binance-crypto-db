# graceful-shutdown Specification

## Purpose

Provides centralized, coordinated lifecycle shutdown orchestration for the trading appliance upon receiving termination signals, ensuring zero data loss and clean connection termination.

## ADDED Requirements

### Requirement: Root Signal Interception
The supervisor runtime SHALL listen for OS termination signals `SIGINT` (Ctrl+C) and `SIGTERM` at the process root, propagating a unified cancellation token to all active actors upon receipt.

#### Scenario: User issues SIGINT via Ctrl+C
- **WHEN** the user triggers `SIGINT` (Ctrl+C) in the terminal
- **THEN** the root supervisor catches the signal and transitions the cancellation token to the cancelled state without abrupt process termination

#### Scenario: Systemd issues SIGTERM
- **WHEN** the host operating system or systemd issues `SIGTERM` to the process
- **THEN** the root supervisor catches the signal and initiates the cascading shutdown pipeline identically to `SIGINT`

### Requirement: Ingress Connection Teardown
All market data ingestion actors (`PublicStreamActor`, `FuturesStreamActor`, `UserStreamActor`) SHALL monitor the cancellation token, terminate incoming stream processing loops, transmit WebSocket RFC 6455 `Close` frames to Binance with a timeout not exceeding 1.5 seconds, and drop their broadcast channel senders.

#### Scenario: Clean WebSocket disconnect
- **WHEN** the cancellation token is triggered
- **THEN** the ingestion actors send a clean close frame to active Binance WebSocket connections and exit within 1.5 seconds

#### Scenario: Ingestion producer drop
- **WHEN** all ingestion actors exit their run loops
- **THEN** all cloned senders for the `MarketEvent` broadcast channel are dropped, signaling channel closure to downstream subscribers

### Requirement: Cascading Event Bus Drain
The storage subsystem SHALL consume all remaining unread `MarketEvent` instances from the broadcast channel until channel closure is detected before terminating the storage actor run loop.

#### Scenario: Event queue drain before actor stop
- **WHEN** ingestion actors terminate and close the broadcast bus
- **THEN** `StorageActor` processes and buffers all remaining queued `MarketEvent` messages until `broadcast::error::RecvError::Closed` is received

### Requirement: Bounded Teardown Timeout
The root supervisor SHALL enforce a strict maximum deadline of 5.0 seconds for the entire shutdown sequence. If any subsystem fails to complete within 5.0 seconds, the runtime MUST log a fatal error and terminate the process.

#### Scenario: Subsystem hang prevention
- **WHEN** a network socket or actor fails to exit within 5.0 seconds of the initial shutdown signal
- **THEN** the supervisor aborts remaining tasks, logs a critical error, and forces process termination with exit code 1
