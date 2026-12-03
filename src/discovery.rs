use agent_kit::{providers::types::AgentProviderConfig, AgentClient};
use clap::ValueEnum;
use serde_json::{json, Value};

use crate::protocol::{supported_effort, Failure, Provider};

pub fn list_providers() -> Result<Value, Failure> {
    let client = AgentClient::new("agkit");
    let mut providers = Vec::new();
    for provider in Provider::value_variants() {
        let adapter = client
            .provider(provider.id())
            .map_err(|error| Failure::provider(error, false))?;
        providers.push(json!({"providerId": adapter.id(), "displayName": adapter.display_name()}));
    }
    Ok(json!({"providers": providers}))
}

pub async fn list_models(provider: Provider) -> Result<Value, Failure> {
    let client = AgentClient::new("agkit");
    let models = client
        .list_models(provider.id(), &AgentProviderConfig::default())
        .await
        .map_err(|error| Failure::provider(error, false))?;
    let models: Vec<_> = models
        .into_iter()
        .map(|model| {
            let effort_levels: Vec<_> = model
                .effort_levels
                .into_iter()
                .filter(|effort| supported_effort(effort))
                .collect();
            json!({"id": model.id, "label": model.label, "effortLevels": effort_levels})
        })
        .collect();
    Ok(json!({"providerId": provider.id(), "models": models}))
}
