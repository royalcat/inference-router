//! Operator commands that run without starting the HTTP server.

use std::sync::Arc;

use time::OffsetDateTime;
use uuid::Uuid;

use crate::manage::tokens::{ManagementTokenStore, SCOPE_READ, SCOPE_WRITE};
use crate::store::{Store, UserRecord};

pub async fn management_token(
    store: Arc<dyn Store>,
    command: &str,
    args: &[String],
) -> anyhow::Result<()> {
    match command {
        "create" => {
            let email = flag(args, "--email")
                .ok_or_else(|| anyhow::anyhow!("--email is required"))?
                .to_ascii_lowercase();
            let name = flag(args, "--name").unwrap_or_else(|| "cli".to_string());
            let read_only = args.iter().any(|arg| arg == "--read-only");
            let expires_days = flag(args, "--expires-days")
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(90);
            let user = match store.user_by_email(&email).await? {
                Some(user) => {
                    if user.role != "admin" {
                        anyhow::bail!(
                            "{} exists but is not an administrator; promote it in the UI first",
                            user.email
                        );
                    }
                    if user.disabled {
                        anyhow::bail!("{} is disabled", user.email);
                    }
                    user
                }
                None => {
                    let user = UserRecord {
                        id: Uuid::now_v7(),
                        email: email.clone(),
                        name: email.clone(),
                        role: "admin".to_string(),
                        disabled: false,
                        created_at: OffsetDateTime::now_utc(),
                        last_login_at: None,
                    };
                    store.insert_user(&user).await?;
                    user
                }
            };
            let scopes = if read_only {
                vec![SCOPE_READ.to_string()]
            } else {
                vec![SCOPE_READ.to_string(), SCOPE_WRITE.to_string()]
            };
            let expires_at = (expires_days > 0)
                .then(|| OffsetDateTime::now_utc() + time::Duration::days(expires_days));
            let created = ManagementTokenStore::new(store.clone())
                .create(user.id, &name, scopes, expires_at)
                .await?;
            if let Err(error) = store
                .audit(
                    Some(user.id),
                    "management_token.created",
                    Some(&created.record.name),
                    Some(&serde_json::json!({
                        "source": "cli",
                        "token_id": created.record.id,
                        "scopes": created.record.scopes,
                    })),
                )
                .await
            {
                eprintln!("warning: could not write audit log: {error}");
            }
            println!("{}", created.plaintext);
            println!("# this token is shown once");
            Ok(())
        }
        "list" => {
            let tokens = ManagementTokenStore::new(store).list(None).await?;
            for token in tokens {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    token.id,
                    token.prefix,
                    token.name,
                    token.user_id,
                    token.scopes.join(","),
                    token
                        .revoked_at
                        .map(|_| "revoked".to_string())
                        .unwrap_or_else(|| {
                            token
                                .expires_at
                                .map(|value| format!("expires {value}"))
                                .unwrap_or_else(|| "active".to_string())
                        })
                );
            }
            Ok(())
        }
        "revoke" => {
            let id = flag(args, "--id")
                .or_else(|| args.first().cloned())
                .ok_or_else(|| anyhow::anyhow!("token id is required"))?;
            let id = Uuid::parse_str(&id)?;
            ManagementTokenStore::new(store.clone()).revoke(id).await?;
            if let Err(error) = store
                .audit(
                    None,
                    "management_token.revoked",
                    Some(&id.to_string()),
                    Some(&serde_json::json!({"source": "cli"})),
                )
                .await
            {
                eprintln!("warning: could not write audit log: {error}");
            }
            println!("revoked {id}");
            Ok(())
        }
        other => Err(anyhow::anyhow!(
            "unknown management-token command {other}; use create, list or revoke"
        )),
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .cloned()
}
