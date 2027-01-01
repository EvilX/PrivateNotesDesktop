//! Токены в Secret Service (GNOME Keyring).

use private_notes_core::http::{TokenStore, Tokens};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Keyring {
    attributes: HashMap<&'static str, String>,
    label: String,
    /// Если хранилище ключей недоступно, вход действует до закрытия приложения.
    memory: Mutex<Option<Tokens>>,
    failed: AtomicBool,
}

impl Keyring {
    pub fn new(server: &str, email: &str) -> Self {
        Keyring {
            attributes: HashMap::from([
                ("xdg:schema", crate::APP_ID.to_owned()),
                ("server", server.to_owned()),
                ("email", email.to_owned()),
            ]),
            label: format!("Private Notes: {email}"),
            memory: Mutex::new(None),
            failed: AtomicBool::new(false),
        }
    }

    /// Последняя запись в хранилище ключей не удалась.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    async fn open() -> oo7::Result<oo7::Keyring> {
        let keyring = oo7::Keyring::new().await?;
        keyring.unlock().await?;
        Ok(keyring)
    }

    async fn read(&self) -> Option<Tokens> {
        let items = Self::open().await.ok()?.search_items(&self.attributes).await.ok()?;
        let secret = items.first()?.secret().await.ok()?;
        serde_json::from_slice(secret.as_bytes()).ok()
    }
}

impl TokenStore for Keyring {
    fn load(&self) -> Option<Tokens> {
        let mut memory = self.memory.lock().unwrap();
        if memory.is_none() {
            *memory = async_io::block_on(self.read());
        }
        memory.clone()
    }

    fn reload(&self) -> Option<Tokens> {
        let saved = async_io::block_on(self.read());
        let mut memory = self.memory.lock().unwrap();
        // В хранилище может лежать старое, если последняя запись не удалась.
        if saved.is_some() && !self.failed() {
            *memory = saved;
        }
        memory.clone()
    }

    fn save(&self, tokens: &Tokens) {
        *self.memory.lock().unwrap() = Some(tokens.clone());
        let secret = serde_json::json!({"access": tokens.access, "refresh": tokens.refresh});
        let result = async_io::block_on(async {
            let keyring = Self::open().await?;
            keyring.create_item(&self.label, &self.attributes, secret.to_string(), true).await
        });
        self.failed.store(result.is_err(), Ordering::Relaxed);
    }

    fn clear(&self) {
        *self.memory.lock().unwrap() = None;
        let _ = async_io::block_on(async { Self::open().await?.delete(&self.attributes).await });
    }
}
