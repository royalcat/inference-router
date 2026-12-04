use std::sync::Arc;

use sqlx::postgres::PgPoolOptions;

use crate::store::Store;
use crate::store::postgres::PostgresStore;
use crate::store::turso::TursoStore;

#[derive(Clone)]
pub struct Db {
    store: Arc<dyn Store>,
}

impl Db {
    pub async fn connect(
        database_url: &str,
        backend: Option<&str>,
    ) -> Result<Self, crate::store::StoreError> {
        let store: Arc<dyn Store> = if let Some(backend) = backend {
            match backend {
                "postgres" => Arc::new(PostgresStore::new(connect_postgres(database_url).await?)),
                "turso" => Arc::new(TursoStore::open(turso_path(database_url)).await?),
                other => {
                    return Err(crate::store::StoreError::Invalid(format!(
                        "unknown database backend {other}"
                    )));
                }
            }
        } else if database_url.starts_with("postgres://")
            || database_url.starts_with("postgresql://")
        {
            Arc::new(PostgresStore::new(connect_postgres(database_url).await?))
        } else {
            Arc::new(TursoStore::open(turso_path(database_url)).await?)
        };
        Ok(Self { store })
    }

    pub fn store(&self) -> Arc<dyn Store> {
        self.store.clone()
    }

    pub async fn migrate(&self) -> Result<(), crate::store::StoreError> {
        self.store.migrate().await
    }
}

async fn connect_postgres(database_url: &str) -> Result<sqlx::PgPool, crate::store::StoreError> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await
        .map_err(|error| crate::store::StoreError::Database(error.to_string()))
}

fn turso_path(database_url: &str) -> &str {
    database_url
        .strip_prefix("turso:")
        .or_else(|| database_url.strip_prefix("file:"))
        .unwrap_or(database_url)
}
