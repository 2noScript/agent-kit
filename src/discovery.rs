use crate::protocol::{
    supported_effort, Failure, ModelEntry, ModelList, Provider, ProviderEntry, ProviderList,
    ProviderStatus, ProviderStatuses, QuotaEntry, QuotaReport, QuotaWindow,
};
use agent_kit::providers::{get_provider, provider::AgentProvider, types::AgentProviderConfig};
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
        Ok(ProviderStatus {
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
    let readings = adapter_for(provider)?
        .read_quota()
        .await
        .map_err(|error| Failure::provider(error, false))?;
    let quotas: Vec<_> = readings
        .into_iter()
        .map(|reading| {
            let snapshot = reading.snapshot;
            QuotaEntry {
                name: reading.name,
                available: snapshot.available,
                source: snapshot.source,
                status: snapshot.status,
                remaining_percent: snapshot.remaining_percent,
                reset_at: snapshot.reset_at,
                windows: snapshot
                    .windows
                    .into_iter()
                    .map(|window| QuotaWindow {
                        id: window.id,
                        name: window.label,
                        remaining_percent: window.remaining_percent,
                        status: window.status,
                        reset_at: window.reset_at,
                    })
                    .collect(),
                usage: snapshot.usage,
                summary: snapshot.summary,
                updated_at: snapshot.updated_at,
            }
        })
        .collect();
    Ok(QuotaReport {
        provider_id: provider,
        available: quotas.iter().any(|entry| entry.available),
        quotas,
    })
}
