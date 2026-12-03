use std::path::Path;

use agent_kit::providers::provider::AgentProvider;
use uuid::Uuid;

use crate::{
    cli::env_path,
    discovery,
    protocol::{Failure, Provider},
    storage::Store,
};

pub fn profile_key(adapter: &dyn AgentProvider) -> Result<String, Failure> {
    let home = env_path("HOME")
        .or_else(|| env_path("USERPROFILE"))
        .ok_or_else(|| {
            Failure::new(
                "profile_unavailable",
                "Cannot locate the provider CLI's home directory",
            )
        })?;
    let path = adapter.managed_profile_path(&home).ok_or_else(|| {
        Failure::new(
            "profile_unavailable",
            "The provider has no managed profile path",
        )
    })?;
    path.into_os_string().into_string().map_err(|_| {
        Failure::new(
            "profile_unavailable",
            "The provider profile path is not valid UTF-8",
        )
    })
}

pub async fn delete(root: &Path, id: Uuid) -> Result<(), Failure> {
    let store = Store::open(root)?;
    let _lock = store.try_lock_session(id)?;
    if !store.exists(id)? {
        return Err(Failure::unknown_session());
    }
    store.validate_deletion_workspace(id)?;

    let pending = store.providers_pending_deletion(id)?;
    let mut targets = Vec::with_capacity(pending.len());
    for link in pending {
        let provider = Provider::from_adapter_id(&link.provider_id).ok_or_else(|| {
            Failure::new(
                "storage_error",
                "Unknown provider in the agkit session store",
            )
        })?;
        let adapter = discovery::adapter_for(provider)?;
        if profile_key(adapter).map_err(|error| provider_failure(provider, error))?
            != link.profile_key
        {
            return Err(provider_failure(
                provider,
                Failure::new(
                    "profile_mismatch",
                    "Use the CLI profile that created the provider session",
                ),
            ));
        }
        targets.push((provider, adapter, link.session_id));
    }

    store.begin_deletion(id)?;
    for (provider, adapter, provider_session_id) in targets {
        let cwd = store.working_dir(id, provider.adapter_id())?;
        adapter
            .delete_managed_session(&provider_session_id, &cwd)
            .await
            .map_err(|error| provider_failure(provider, Failure::provider(error, false)))?;
        store.mark_provider_deleted(id, provider.adapter_id())?;
    }
    store.finish_deletion(id)
}

fn provider_failure(provider: Provider, error: Failure) -> Failure {
    Failure::new(
        error.code,
        format!(
            "Could not delete the {} session. {}",
            provider.id(),
            error.message
        ),
    )
}
