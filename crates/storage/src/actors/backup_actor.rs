use anyhow::bail;
use chrono::Utc;
use common::actors::{Actor, ActorType, ControlMessage};
use futures_util::future::BoxFuture;
use std::env;
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{error, info};
use uuid::Uuid;

use crate::{actors::BackupScriptError, db::get_previous_date_components};

/// Formats the target database filename for the previous 24-hour UTC calendar day.
///
/// # Complexity Analysis
/// - Time Complexity: O(1) date subtraction and formatting.
/// - Space Complexity: O(1) heap allocation for the resulting filename string.
#[inline]
pub fn format_previous_day_db_name(date: chrono::DateTime<Utc>) -> String {
    let (prev_year, prev_month, prev_day) = get_previous_date_components(date);
    format!("crypto_{}_{:02}_{:02}.db", prev_year, prev_month, prev_day)
}

pub struct BackupOneShotActor {
    id: Uuid,
}

impl Actor for BackupOneShotActor {
    fn id(&self) -> Uuid {
        self.id
    }
    fn name(&self) -> ActorType {
        ActorType::Dynamic
    }

    fn run(
        &mut self,
        supervisor_tx: mpsc::Sender<ControlMessage>,
    ) -> BoxFuture<'_, anyhow::Result<()>> {
        Box::pin(async move {
            let hearbeat_handle = self.spawn_heartbeat(supervisor_tx.clone());

            let data_folder_env = env::var("WORKDIR").expect("WORKDIR must be set");
            let data_folder = format!("{}/sqlitedata", data_folder_env);

            let db_filename = format_previous_day_db_name(Utc::now());

            let utils_path = env::var("UTILS").expect("UTILS must be set");

            let result = Command::new(format!("{}/dump_db.sh", utils_path))
                .arg(data_folder)
                .arg(db_filename)
                .output()
                .await;

            match result {
                Ok(output) => {
                    if output.status.success() {
                        info!("Backup finished successfully!");
                        let stdout = String::from_utf8_lossy(&output.stdout);
                        info!("{}", stdout);
                    } else {
                        let code = output.status.code().unwrap_or(-1);

                        let error_enum = BackupScriptError::from(code);
                        let stderr = String::from_utf8_lossy(&output.stderr);

                        error!("Backup failed: {}", error_enum);
                        error!("Script Stderr: {}", stderr);
                        hearbeat_handle.abort();
                        bail!(error_enum);
                    }
                }
                Err(err) => {
                    bail!("Failed to execute command: {}", err);
                }
            }

            if supervisor_tx
                .send(ControlMessage::Shutdown(self.id))
                .await
                .is_err()
            {
                hearbeat_handle.abort();
            };
            Ok(())
        })
    }
}

impl BackupOneShotActor {
    pub fn new() -> Self {
        Self { id: Uuid::new_v4() }
    }
}

impl Default for BackupOneShotActor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_format_previous_day_db_name() {
        let dt = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 5).unwrap();
        let filename = format_previous_day_db_name(dt);
        assert_eq!(filename, "crypto_2026_09_30.db");

        // Year rollover
        let new_year = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 1).unwrap();
        let filename = format_previous_day_db_name(new_year);
        assert_eq!(filename, "crypto_2025_12_31.db");
    }
}
