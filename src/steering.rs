use std::{path::Path, time::Duration};

use agent_kit::providers::provider::SteerRequest;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{
    protocol::{parse_session_id, Failure, SteerResult},
    storage::{SteerStatus, Store, Turn},
};

const POLL: Duration = Duration::from_millis(100);
const ACK_TIMEOUT: Duration = Duration::from_secs(15);

pub async fn send(
    directory: &Path,
    session: &str,
    expected_turn: Option<&str>,
    prompt: String,
) -> Result<SteerResult, Failure> {
    let session = parse_session_id(session)?;
    let expected_turn = expected_turn
        .map(|id| {
            Uuid::parse_str(id).map_err(|_| Failure::new("invalid_request", "Invalid turn ID"))
        })
        .transpose()?
        .map(|id| id.to_string());
    if prompt.trim().is_empty() || prompt.contains('\0') || prompt.len() > 8192 {
        return Err(Failure::new(
            "invalid_request",
            "Steering text must be nonempty, contain no NUL, and be at most 8 KiB",
        ));
    }
    if !crate::storage::queries::has_session(directory, session)? {
        return Err(Failure::unknown_session());
    }
    let store = Store::open(directory)?;
    let turn = store
        .active_steerable_turn(session)?
        .ok_or_else(no_active_turn)?;
    if expected_turn
        .as_ref()
        .is_some_and(|expected| expected != &turn)
    {
        return Err(Failure::new(
            "turn_id_mismatch",
            "A different turn is active",
        ));
    }
    if !is_running(&store, session)? {
        return Err(no_active_turn());
    }
    let request = Uuid::new_v4().to_string();
    store.submit_steering(&turn, &request, &prompt)?;
    let wait = async {
        loop {
            let mut status = store.steering_status(&request)?;
            if matches!(status, SteerStatus::Waiting) && !is_running(&store, session)? {
                // The turn can save the acknowledgment before releasing its lock.
                status = store.steering_status(&request)?;
                if matches!(status, SteerStatus::Waiting) {
                    return Err(no_active_turn());
                }
            }
            match status {
                SteerStatus::Accepted => return Ok(()),
                SteerStatus::Rejected(error) => return Err(Failure::provider(error, false)),
                SteerStatus::Ended => return Err(no_active_turn()),
                SteerStatus::Waiting => {}
            }
            tokio::time::sleep(POLL).await;
        }
    };
    match tokio::time::timeout(ACK_TIMEOUT, wait).await {
        Ok(result) => result?,
        Err(_) => {
            let withdrawn = store.withdraw_steering(&request)?;
            return Err(Failure::new(
                "timeout",
                if withdrawn {
                    "The steering request timed out before delivery"
                } else {
                    "The provider has not confirmed steering. Delivery is uncertain"
                },
            ));
        }
    }
    Ok(SteerResult {
        session_id: session.to_string(),
        turn_id: turn,
        accepted: true,
    })
}

fn no_active_turn() -> Failure {
    Failure::new(
        "no_active_turn",
        "There is no active steerable turn in this session",
    )
}

fn is_running(store: &Store, session: Uuid) -> Result<bool, Failure> {
    match store.try_lock_session(session) {
        Ok(_) => Ok(false),
        Err(error) if error.code == "session_busy" => Ok(true),
        Err(error) => Err(error),
    }
}

pub async fn bridge(
    store: &Store,
    turn: &Turn,
    requests: mpsc::Sender<SteerRequest>,
) -> Result<(), Failure> {
    loop {
        if requests.is_closed() {
            return Ok(());
        }
        if let Some((id, prompt)) = store.take_steering(turn)? {
            let (reply, confirmation) = oneshot::channel();
            let result = if requests.send(SteerRequest { prompt, reply }).await.is_ok() {
                confirmation.await.ok()
            } else {
                None
            };
            store.finish_steering(&id, result)?;
        }
        tokio::select! {
            _ = requests.closed() => return Ok(()),
            _ = tokio::time::sleep(POLL) => {}
        }
    }
}
