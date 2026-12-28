//! The models people have set up.

use std::sync::Arc;

use serde_json::json;
use spawn_orch_audit::{Action, AuditError, Entry, append};
use spawn_orch_kernel::{Clock, Db, Migrator, ids};
use spawn_orch_registry::{Principal, Scope};

use crate::{
    address::{Address, AddressError},
    chat_api::{ChatApi, Offer},
    model::{Key, ModelError},
    providers::PROVIDERS,
};

const MODEL_ADD: Action = Action::new("assistant.model_add");
const MODEL_CHOOSE: Action = Action::new("assistant.model_choose");
const MODEL_REMOVE: Action = Action::new("assistant.model_remove");

const MAX_NAME: usize = 60;
const MAX_MODEL: usize = 200;
const MAX_MODELS: i64 = 50;

/// This module's migrations.
#[must_use]
pub fn migrator() -> Migrator {
    sqlx::migrate!("./migrations")
}

/// Why something was not done.
#[derive(Debug, thiserror::Error)]
pub enum ModelsError {
    /// The caller's token lacks the scope.
    #[error("this action needs the {0} scope")]
    Forbidden(Scope),
    /// No such model.
    #[error("no such model")]
    NotFound,
    /// The name is empty, too long or taken.
    #[error("give it a name of 1 to {MAX_NAME} characters that no other model has")]
    Name,
    /// The provider's name for the model is too long.
    #[error("the model's own name is too long")]
    Model,
    /// The address is not taken.
    #[error(transparent)]
    Address(#[from] AddressError),
    /// There are enough.
    #[error("there are {MAX_MODELS} models already; remove one first")]
    TooMany,
    /// The provider wants a key.
    #[error("paste your API key; the provider gives you one on its website")]
    NoKey,
    /// Nothing listens where models on this computer usually do.
    #[error(
        "no model was found on this computer; start llama.cpp, Ollama or LM Studio first, or \
         choose Another address"
    )]
    NothingHere,
    /// The provider offers nothing that can be used.
    #[error("there is no model here that the assistant can work with")]
    NoModels,
    /// The provider was added, but no model of it was chosen yet.
    #[error("choose a model first")]
    Unchosen,
    /// It cannot be used.
    #[error(transparent)]
    Unusable(#[from] ModelError),
    /// Storage failed.
    #[error("storage error")]
    Store(#[from] sqlx::Error),
    /// Writing the audit row failed, so nothing was changed.
    #[error("audit error")]
    Audit(#[from] AuditError),
}

/// A model to add.
#[derive(Debug)]
pub struct NewModel<'a> {
    /// What people call it here.
    pub name: &'a str,
    /// Where it is, as typed.
    pub address: &'a str,
    /// The provider's name for it; empty if it is still to be chosen.
    pub model: &'a str,
    /// The provider's key, if it wants one.
    pub key: Option<Key>,
}

/// A model that is set up. Its key is not in here, only whether it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// Its id (`m_…`).
    pub model_id: String,
    /// What people call it here.
    pub name: String,
    /// Where it is.
    pub address: Address,
    /// The provider's name for it; empty if it is still to be chosen.
    pub model: String,
    /// Whether it has a key.
    pub has_key: bool,
}

/// Which models there are. Setting them up needs `node:approve`, as other
/// settings of the control machine do; using them needs `node:exec`.
///
/// There is no way to change an address: a saved key would then be sent to
/// another computer. Remove the model and add it again.
#[derive(Clone)]
pub struct Models {
    db: Db,
    clock: Arc<dyn Clock>,
}

type Row = (String, String, String, String, bool);

impl Models {
    /// Over the migrated database.
    #[must_use]
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }

    /// Adds a provider: `provider` is one of [`PROVIDERS`], or anything else
    /// for the one at `address`. The provider is asked for its models, which
    /// also shows whether the key is good. If it has only one, that is taken;
    /// otherwise [`Models::choose`] comes next.
    ///
    /// # Errors
    /// [`ModelsError`]; then nothing was saved.
    pub async fn connect(
        &self,
        by: &Principal,
        provider: &str,
        address: &str,
        key: Option<Key>,
    ) -> Result<Saved, ModelsError> {
        require(by, Scope::NodeApprove)?;
        let known = PROVIDERS.iter().find(|one| one.id == provider);
        if known.is_some_and(|one| one.needs_key) && key.is_none() {
            return Err(ModelsError::NoKey);
        }
        let given = [address];
        let addresses = known.map_or(&given[..], |one| one.addresses);
        let mut found = None;
        for address in addresses {
            let api = ChatApi::new(Address::parse(address)?, String::new(), key.clone())?;
            match api.offers().await {
                Ok(offers) if !offers.is_empty() => {
                    found = Some((*address, offers));
                    break;
                }
                // Of several places, most have nothing.
                _ if addresses.len() > 1 => {}
                Ok(_) => return Err(ModelsError::NoModels),
                Err(err) => return Err(err.into()),
            }
        }
        let (address, offers) = found.ok_or(ModelsError::NothingHere)?;
        let (name, model) = match offers.as_slice() {
            [only] => (only.name.as_str(), only.id.as_str()),
            _ => (known.map_or("Models", |one| one.name), ""),
        };
        let name = self.free_name(name, "").await?;
        let new = NewModel {
            name: &name,
            address,
            model,
            key,
        };
        self.add(by, new).await
    }

    /// What a saved provider offers.
    ///
    /// # Errors
    /// [`ModelsError`].
    pub async fn offers(
        &self,
        by: &Principal,
        model_id: &str,
    ) -> Result<(Saved, Vec<Offer>), ModelsError> {
        require(by, Scope::NodeApprove)?;
        let (saved, api) = self.read(model_id).await?;
        let offers = api.offers().await?;
        Ok((saved, offers))
    }

    /// Takes one of the models that the provider offers, which gives this
    /// entry its name. The address and the key stay.
    ///
    /// # Errors
    /// [`ModelsError::NotFound`] if it is not offered, or another.
    pub async fn choose(
        &self,
        by: &Principal,
        model_id: &str,
        model: &str,
    ) -> Result<(), ModelsError> {
        let (_, offers) = self.offers(by, model_id).await?;
        let offer = offers
            .into_iter()
            .find(|offer| offer.id == model && offer.id.len() <= MAX_MODEL)
            .ok_or(ModelsError::NotFound)?;
        let name = self.free_name(&offer.name, model_id).await?;
        let mut tx = self.db.writer().begin().await?;
        let changed =
            sqlx::query("UPDATE assistant_models SET model = ?, name = ? WHERE model_id = ?")
                .bind(&offer.id)
                .bind(&name)
                .bind(model_id)
                .execute(&mut *tx)
                .await?;
        if changed.rows_affected() == 0 {
            return Err(ModelsError::NotFound);
        }
        let entry = Entry {
            action: MODEL_CHOOSE,
            actor: by.user_id(),
            subject: model_id,
            node_id: None,
            reason: None,
            detail: json!({ "name": name, "model": offer.id }),
        };
        append(&mut tx, self.clock.now(), &entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// `name`, with a number if another entry than `own` has it.
    async fn free_name(&self, name: &str, own: &str) -> Result<String, ModelsError> {
        let taken: Vec<String> =
            sqlx::query_scalar("SELECT name FROM assistant_models WHERE model_id <> ?")
                .bind(own)
                .fetch_all(self.db.reader())
                .await?;
        let plain: String = name.chars().filter(|c| !c.is_control()).collect();
        // Room for the number.
        let name: String = plain.trim().chars().take(MAX_NAME - 5).collect();
        let is_free = |name: &str| !taken.iter().any(|one| one.eq_ignore_ascii_case(name));
        if is_free(&name) {
            return Ok(name);
        }
        let mut numbered = (2..=MAX_MODELS + 1).map(|number| format!("{name} ({number})"));
        numbered.find(|name| is_free(name)).ok_or(ModelsError::Name)
    }

    /// Adds a model whose details are known.
    ///
    /// # Errors
    /// [`ModelsError`].
    pub async fn add(&self, by: &Principal, new: NewModel<'_>) -> Result<Saved, ModelsError> {
        require(by, Scope::NodeApprove)?;
        let name = new.name.trim();
        let long = name.chars().count();
        if !(1..=MAX_NAME).contains(&long) || name.chars().any(char::is_control) {
            return Err(ModelsError::Name);
        }
        let model = new.model.trim();
        if model.len() > MAX_MODEL || model.chars().any(char::is_control) {
            return Err(ModelsError::Model);
        }
        let saved = Saved {
            model_id: ids::new_id("m"),
            name: name.to_owned(),
            address: Address::parse(new.address)?,
            model: model.to_owned(),
            has_key: new.key.is_some(),
        };
        let now = self.clock.now();
        let mut tx = self.db.writer().begin().await?;
        let (count, taken): (i64, bool) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(MAX(name = ? COLLATE NOCASE), 0) FROM assistant_models",
        )
        .bind(&saved.name)
        .fetch_one(&mut *tx)
        .await?;
        if taken {
            return Err(ModelsError::Name);
        }
        if count >= MAX_MODELS {
            return Err(ModelsError::TooMany);
        }
        sqlx::query(
            "INSERT INTO assistant_models \
             (model_id, name, address, model, api_key, created_at, created_by) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&saved.model_id)
        .bind(&saved.name)
        .bind(saved.address.to_string())
        .bind(&saved.model)
        .bind(new.key.as_ref().map(Key::expose))
        .bind(now.0)
        .bind(by.user_id())
        .execute(&mut *tx)
        .await?;
        let entry = Entry {
            action: MODEL_ADD,
            actor: by.user_id(),
            subject: &saved.model_id,
            node_id: None,
            reason: None,
            detail: json!({
                "name": saved.name,
                "address": saved.address.to_string(),
                "model": saved.model,
                "has_key": saved.has_key,
            }),
        };
        append(&mut tx, now, &entry).await?;
        tx.commit().await?;
        Ok(saved)
    }

    /// Removes a model, and its key.
    ///
    /// # Errors
    /// [`ModelsError`].
    pub async fn remove(&self, by: &Principal, model_id: &str) -> Result<(), ModelsError> {
        require(by, Scope::NodeApprove)?;
        let mut tx = self.db.writer().begin().await?;
        let name: String =
            sqlx::query_scalar("DELETE FROM assistant_models WHERE model_id = ? RETURNING name")
                .bind(model_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(ModelsError::NotFound)?;
        let entry = Entry {
            action: MODEL_REMOVE,
            actor: by.user_id(),
            subject: model_id,
            node_id: None,
            reason: None,
            detail: json!({ "name": name }),
        };
        append(&mut tx, self.clock.now(), &entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every model, by name.
    ///
    /// # Errors
    /// [`ModelsError::Forbidden`] or storage.
    pub async fn list(&self, by: &Principal) -> Result<Vec<Saved>, ModelsError> {
        require(by, Scope::NodeExec)?;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT model_id, name, address, model, api_key IS NOT NULL \
             FROM assistant_models ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(self.db.reader())
        .await?;
        rows.into_iter().map(saved).collect()
    }

    /// Opens a model to talk to.
    ///
    /// # Errors
    /// [`ModelsError`].
    pub async fn open(
        &self,
        by: &Principal,
        model_id: &str,
    ) -> Result<(Saved, ChatApi), ModelsError> {
        require(by, Scope::NodeExec)?;
        let (saved, api) = self.read(model_id).await?;
        if saved.model.is_empty() {
            return Err(ModelsError::Unchosen);
        }
        Ok((saved, api))
    }

    async fn read(&self, model_id: &str) -> Result<(Saved, ChatApi), ModelsError> {
        let row: Option<(String, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT model_id, name, address, model, api_key \
             FROM assistant_models WHERE model_id = ?",
        )
        .bind(model_id)
        .fetch_optional(self.db.reader())
        .await?;
        let (id, name, address, model, key) = row.ok_or(ModelsError::NotFound)?;
        let key = key.map(zeroize::Zeroizing::new);
        let saved = saved((id, name, address, model, key.is_some()))?;
        let key = key.as_deref().and_then(|key| Key::new(key));
        let api = ChatApi::new(saved.address.clone(), saved.model.clone(), key)?;
        Ok((saved, api))
    }
}

fn saved((model_id, name, address, model, has_key): Row) -> Result<Saved, ModelsError> {
    Ok(Saved {
        model_id,
        name,
        address: Address::parse(&address)?,
        model,
        has_key,
    })
}

fn require(by: &Principal, scope: Scope) -> Result<(), ModelsError> {
    if by.has(scope) {
        Ok(())
    } else {
        Err(ModelsError::Forbidden(scope))
    }
}
