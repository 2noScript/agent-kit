use crate::protocol::{
    supported_effort, Failure, ModelEntry, ModelList, Provider, ProviderEntry, ProviderList,
};
use agent_kit::{providers::types::AgentProviderConfig, AgentClient};
use clap::ValueEnum;

pub fn list_providers() -> Result<ProviderList, Failure> {
    let client = AgentClient::new("agkit");
    let mut providers = Vec::new();
    for provider in Provider::value_variants() {
        let adapter = client
            .provider(provider.id())
            .map_err(|error| Failure::provider(error, false))?;
        providers.push(ProviderEntry {
            provider_id: adapter.id(),
            name: adapter.display_name(),
        });
    }
    Ok(ProviderList { providers })
}

pub async fn list_models(provider: Provider) -> Result<ModelList, Failure> {
    let client = AgentClient::new("agkit");
    let models = client
        .list_models(provider.id(), &AgentProviderConfig::default())
        .await
        .map_err(|error| Failure::provider(error, false))?;
    let models = models
        .into_iter()
        .map(|model| ModelEntry {
            id: model.id,
            label: model.label,
            effort_levels: model
                .effort_levels
                .into_iter()
                .filter(|effort| supported_effort(effort))
                .collect(),
        })
        .collect();
    Ok(ModelList {
        provider_id: provider.id(),
        models,
    })
}
