CREATE TABLE mcp_installations (
    client_id TEXT NOT NULL REFERENCES clients(client_id),
    target_id TEXT NOT NULL,
    config_path TEXT NOT NULL,
    config_key TEXT NOT NULL,
    server_name TEXT NOT NULL,
    transport TEXT NOT NULL CHECK (transport IN ('stdio', 'http')),
    package_ref TEXT,
    endpoint_host TEXT,
    fingerprint BLOB NOT NULL,
    installed_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (config_path, config_key, server_name, client_id, target_id)
);

CREATE INDEX mcp_installations_by_client
ON mcp_installations (client_id, target_id, server_name);
