use std::path::Path;

use crate::providers::provider::AgentProvider;
use uuid::Uuid;

use super::{
    storage::Store,
    types::{ChatProvider, Failure},
};

pub fn profile_key(adapter: &dyn AgentProvider) -> Result<String, Failure> {
    let home = ["HOME", "USERPROFILE"]
        .into_iter()
        .find_map(|name| {
            std::env::var_os(name)
                .filter(|path| !path.is_empty())
                .map(std::path::PathBuf::from)
        })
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

pub async fn delete(root: &Path, client_id: &str, id: Uuid) -> Result<(), Failure> {
    let store = Store::open(root)?;
    if !store.exists(client_id, id)? {
        return Err(Failure::unknown_session());
    }
    let _lock = store.try_lock_session(id)?;
    if !store.exists(client_id, id)? {
        return Err(Failure::unknown_session());
    }
    store.validate_deletion_workspace(id)?;

    let pending = store.providers_pending_deletion(id)?;
    let mut targets = Vec::with_capacity(pending.len());
    for link in pending {
        let provider = ChatProvider::from_id(&link.provider_id).ok_or_else(|| {
            Failure::new(
                "storage_error",
                "Unknown provider in the agkit session store",
            )
        })?;
        let adapter = crate::providers::get_provider(provider.id())
            .map_err(|error| Failure::provider(error, false))?;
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
        let cwd = store.working_dir(id, provider.id())?;
        adapter
            .delete_managed_session(&provider_session_id, &cwd)
            .await
            .map_err(|error| provider_failure(provider, Failure::provider(error, false)))?;
        store.mark_provider_deleted(id, provider.id())?;
    }
    store.finish_deletion(id)
}

fn provider_failure(provider: ChatProvider, error: Failure) -> Failure {
    Failure::new(
        error.code,
        format!(
            "Could not delete the {} session. {}",
            provider.cli_id(),
            error.message
        ),
    )
}
