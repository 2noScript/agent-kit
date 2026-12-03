use std::{io, process::Stdio};

use super::types::{
    LoginResult, ModelEntry, ModelList, Provider, ProviderEntry, ProviderList, ProviderStatus,
    ProviderStatuses, QuotaReport,
};
use crate::{
    managed::{supported_effort, Failure},
    providers::{
        get_provider,
        provider::AgentProvider,
        types::{AgentProviderConfig, ProviderAuthState},
    },
};
use chrono::Utc;
use clap::ValueEnum;
use futures_util::future::try_join_all;

pub fn adapter_for(provider: Provider) -> Result<&'static dyn AgentProvider, Failure> {
    get_provider(provider.adapter_id()).map_err(|error| Failure::provider(error, false))
}

pub fn list_providers() -> Result<ProviderList, Failure> {
    let mut providers = Vec::new();
    for provider in Provider::value_variants() {
        let adapter = adapter_for(*provider)?;
        providers.push(ProviderEntry {
            provider_id: *provider,
            name: adapter.display_name(),
        });
    }
    Ok(ProviderList { providers })
}

pub async fn providers_status(provider: Option<Provider>) -> Result<ProviderStatuses, Failure> {
    let providers = provider
        .as_ref()
        .map_or_else(Provider::value_variants, std::slice::from_ref);
    let providers = try_join_all(providers.iter().copied().map(|provider| async move {
        let adapter = adapter_for(provider)?;
        let readiness = adapter.inspect_readiness().await;
        Ok::<_, Failure>(ProviderStatus {
            provider_id: provider,
            name: adapter.display_name(),
            installed: readiness.binary_path.is_some(),
            auth_state: readiness.auth_state,
            binary_path: readiness.binary_path,
        })
    }))
    .await?;
    Ok(ProviderStatuses { providers })
}

pub async fn list_models(provider: Provider) -> Result<ModelList, Failure> {
    let adapter = adapter_for(provider)?;
    let models = adapter
        .list_selectable_models(&AgentProviderConfig::default())
        .await
        .map_err(|error| Failure::provider(error, false))?;
    let models = models
        .into_iter()
        .map(|model| ModelEntry {
            display_id: adapter.model_id_for_display(&model.id).to_owned(),
            id: model.id,
            name: model.label,
            effort_levels: model
                .effort_levels
                .into_iter()
                .filter(|effort| supported_effort(effort))
                .collect(),
        })
        .collect();
    Ok(ModelList {
        provider_id: provider,
        models,
    })
}

pub async fn show_quota(provider: Provider) -> Result<QuotaReport, Failure> {
    let items = adapter_for(provider)?
        .read_quota()
        .await
        .map_err(|error| Failure::provider(error, false))?;
    Ok(QuotaReport {
        provider_id: provider,
        available: !items.is_empty(),
        checked_at: Utc::now(),
        items,
    })
}

/// Return the provider's confirmation prompt when existing credentials may be replaced.
pub fn login_confirmation(name: &str, state: Option<ProviderAuthState>) -> Option<String> {
    match state {
        Some(ProviderAuthState::Ready) => Some(format!(
            "{name} already has credentials. Sign in again and possibly replace them?"
        )),
        Some(ProviderAuthState::Unavailable) | None => Some(format!(
            "{name} sign-in state is unverified. Sign in and possibly replace existing credentials?"
        )),
        _ => None,
    }
}

pub fn login_stdout(json: bool) -> Result<Stdio, Failure> {
    if !json {
        return Ok(Stdio::inherit());
    }
    stderr_as_stdio().map_err(|_| {
        Failure::new(
            "output_unavailable",
            "Could not attach provider login output",
        )
    })
}

pub async fn login(
    provider: Provider,
    adapter: &dyn AgentProvider,
    stdout: Option<Stdio>,
) -> Result<LoginResult, Failure> {
    let completed = stdout.is_some();
    if let Some(stdout) = stdout {
        adapter.login(stdout).await.map_err(Failure::login)?;
    }
    Ok(LoginResult {
        provider_id: provider,
        name: adapter.display_name(),
        completed,
    })
}

fn stderr_as_stdio() -> io::Result<Stdio> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        io::stderr().as_fd().try_clone_to_owned().map(Stdio::from)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        io::stderr()
            .as_handle()
            .try_clone_to_owned()
            .map(Stdio::from)
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Cannot inherit stderr for login",
        ))
    }
}
