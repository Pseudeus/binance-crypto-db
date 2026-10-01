# telegram-service Specification

## MODIFIED Requirements

### Requirement: Interactive Event Loop
The `TelegramService` SHALL implement an interactive event loop using `teloxide` to handle incoming commands alongside outgoing notifications. The event loop MUST have automatic process signal handling disabled (`enable_ctrlc_handler(false)`) and SHALL terminate gracefully when signaled by the supervisor's cancellation mechanism.

#### Scenario: Handling multiple event types
- **WHEN** the service is running
- **THEN** it SHALL concurrently process incoming Telegram updates and internal broadcast messages.

#### Scenario: Disarmed signal interception
- **WHEN** `Ctrl+C` or `SIGINT` is sent to the application process
- **THEN** `TelegramService` does not intercept the signal independently, awaiting explicit shutdown signaling from the supervisor
