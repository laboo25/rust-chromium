use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use uuid::Uuid;

use crate::modules::password_store::{
    b64_decode, b64_encode, ct_eq, decrypt_etm, encrypt_etm, hex_encode, now_unix,
    pbkdf2_hmac_sha256_32, random_bytes_16, random_bytes_32, unwrap_device_key, wrap_device_key,
    zeroize_bytes, PBKDF2_ITERATIONS, VAULT_FILE_VERSION,
};
use crate::registry::{
    BrowserModule, ModuleDescriptor, ModulePhase, ModuleRegistry, APP_VERSION,
};

const MAX_SHORT: usize = 160;
const MAX_EMAIL: usize = 254;
const MAX_ADDR: usize = 300;
const MAX_NOTE_CONTENT: usize = 32_768;

fn default_auto_lock() -> u32 {
    15
}

fn default_note_category() -> String {
    "General".to_string()
}

fn trim_cap(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}

pub fn normalize_digits(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub fn luhn_check(digits: &str) -> bool {
    if digits.len() < 13 || digits.len() > 19 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum: u32 = 0;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = (b - b'0') as u32;
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

pub fn detect_card_brand(digits: &str) -> &'static str {
    if digits.starts_with('4') {
        "Visa"
    } else if digits.starts_with("34") || digits.starts_with("37") {
        "Amex"
    } else if digits.starts_with("6011") || digits.starts_with("65") {
        "Discover"
    } else if digits.starts_with("35") {
        "JCB"
    } else if digits.starts_with("30") || digits.starts_with("36") || digits.starts_with("38") {
        "Diners"
    } else if let Some(p2) = digits.get(0..2).and_then(|s| s.parse::<u32>().ok()) {
        if (51..=55).contains(&p2) {
            "Mastercard"
        } else if let Some(p4) = digits.get(0..4).and_then(|s| s.parse::<u32>().ok()) {
            if (2221..=2720).contains(&p4) {
                "Mastercard"
            } else if (644..=649).contains(&(p4 / 10)) {
                "Discover"
            } else {
                "Card"
            }
        } else {
            "Card"
        }
    } else {
        "Card"
    }
}

fn sanitize_note_category(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "identity" => "Identity",
        "finance" => "Finance",
        "recovery" => "Recovery",
        "work" => "Work",
        "other" => "Other",
        _ => "General",
    }
    .to_string()
}

fn normalize_exp_year(raw: u16) -> Result<u16, String> {
    let y = if raw < 100 { 2000 + raw } else { raw };
    if (2000..=2100).contains(&y) {
        Ok(y)
    } else {
        Err("Expiry year must be between 2000 and 2100".to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressRecord {
    pub id: String,
    pub label: String,
    pub full_name: String,
    #[serde(default)]
    pub organization: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    pub street: String,
    #[serde(default)]
    pub apartment: String,
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    pub country: String,
    #[serde(default)]
    pub favorite: bool,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRecord {
    pub id: String,
    pub label: String,
    pub cardholder_name: String,
    pub card_number: String,
    pub brand: String,
    pub last4: String,
    pub exp_month: u8,
    pub exp_year: u16,
    #[serde(default)]
    pub cvv: String,
    #[serde(default)]
    pub billing_zip: String,
    #[serde(default)]
    pub favorite: bool,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecureNoteRecord {
    pub id: String,
    pub label: String,
    #[serde(default = "default_note_category")]
    pub category: String,
    pub content: String,
    #[serde(default)]
    pub favorite: bool,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

/// Redacted payment card returned in list responses (never exposes PAN or CVV).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSummary {
    pub id: String,
    pub label: String,
    pub cardholder_name: String,
    pub brand: String,
    pub last4: String,
    pub exp_month: u8,
    pub exp_year: u16,
    pub has_cvv: bool,
    pub billing_zip: String,
    pub favorite: bool,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

/// Redacted secure note returned in list responses (never exposes note body).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteSummary {
    pub id: String,
    pub label: String,
    pub category: String,
    pub content_len: usize,
    pub favorite: bool,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSecretView {
    pub id: String,
    pub label: String,
    pub cardholder_name: String,
    pub card_number: String,
    pub brand: String,
    pub last4: String,
    pub exp_month: u8,
    pub exp_year: u16,
    pub cvv: String,
    pub billing_zip: String,
    pub favorite: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteSecretView {
    pub id: String,
    pub label: String,
    pub category: String,
    pub content: String,
    pub favorite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofillVaultSettings {
    #[serde(default = "default_auto_lock")]
    pub auto_lock_minutes: u32,
}

impl Default for AutofillVaultSettings {
    fn default() -> Self {
        Self {
            auto_lock_minutes: default_auto_lock(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutofillPayload {
    #[serde(default)]
    addresses: Vec<AddressRecord>,
    #[serde(default)]
    cards: Vec<CardRecord>,
    #[serde(default)]
    notes: Vec<SecureNoteRecord>,
    #[serde(default)]
    settings: AutofillVaultSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutofillEnvelope {
    version: u32,
    key_mode: String, // "dpapi" | "master" | "local"
    salt_b64: String,
    iterations: u32,
    wrapped_key_b64: String,
    iv_b64: String,
    ciphertext_b64: String,
    mac_b64: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofillVaultStatus {
    pub locked: bool,
    pub has_master_password: bool,
    pub key_mode: String,
    pub dpapi_active: bool,
    pub address_count: usize,
    pub card_count: usize,
    pub note_count: usize,
    pub total_count: usize,
    pub auto_lock_minutes: u32,
    pub addresses_enabled: bool,
    pub cards_enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofillListView {
    pub status: AutofillVaultStatus,
    pub addresses: Vec<AddressRecord>,
    pub cards: Vec<CardSummary>,
    pub notes: Vec<NoteSummary>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertAddressInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub full_name: String,
    #[serde(default)]
    pub organization: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub apartment: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub favorite: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertCardInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub cardholder_name: String,
    #[serde(default)]
    pub card_number: String,
    #[serde(default)]
    pub exp_month: u8,
    #[serde(default)]
    pub exp_year: u16,
    #[serde(default)]
    pub cvv: String,
    #[serde(default)]
    pub billing_zip: String,
    #[serde(default)]
    pub favorite: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertNoteInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub favorite: bool,
}

struct AutofillInner {
    envelope: Option<AutofillEnvelope>,
    master_key: Option<[u8; 32]>,
    payload: Option<AutofillPayload>,
    address_count_cache: usize,
    card_count_cache: usize,
    note_count_cache: usize,
    auto_lock_minutes_cache: u32,
    key_mode: String,
    has_master_password: bool,
    last_activity_unix: u64,
}

pub struct AutofillStoreModule {
    storage_file: PathBuf,
    inner: RwLock<AutofillInner>,
    write_lock: Mutex<()>,
    change_epoch: AtomicU64,
    csrf_token: String,
}

impl AutofillStoreModule {
    pub fn new(storage_file: PathBuf) -> Self {
        let token = hex_encode(&random_bytes_32());
        Self {
            storage_file,
            inner: RwLock::new(AutofillInner {
                envelope: None,
                master_key: None,
                payload: Some(AutofillPayload::default()),
                address_count_cache: 0,
                card_count_cache: 0,
                note_count_cache: 0,
                auto_lock_minutes_cache: default_auto_lock(),
                key_mode: if cfg!(target_os = "windows") { "dpapi" } else { "local" }.to_string(),
                has_master_password: false,
                last_activity_unix: now_unix(),
            }),
            write_lock: Mutex::new(()),
            change_epoch: AtomicU64::new(1),
            csrf_token: token,
        }
    }

    pub fn csrf_token(&self) -> &str {
        &self.csrf_token
    }

    pub fn verify_csrf(&self, provided: &str) -> bool {
        !provided.is_empty() && ct_eq(provided.as_bytes(), self.csrf_token.as_bytes())
    }

    pub fn change_epoch(&self) -> u64 {
        self.change_epoch.load(Ordering::Relaxed)
    }

    #[inline]
    fn bump_epoch(&self) {
        self.change_epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub fn check_auto_lock(&self) -> bool {
        let should_lock = {
            let Ok(st) = self.inner.read() else {
                return false;
            };
            if !st.has_master_password || st.payload.is_none() {
                false
            } else {
                let mins = st.auto_lock_minutes_cache;
                mins > 0 && now_unix().saturating_sub(st.last_activity_unix) >= (mins as u64) * 60
            }
        };
        if should_lock {
            self.lock();
            true
        } else {
            false
        }
    }

    pub fn lock(&self) {
        if let Ok(mut st) = self.inner.write() {
            if !st.has_master_password {
                return;
            }
            if let Some(ref mut mk) = st.master_key {
                zeroize_bytes(mk);
            }
            st.master_key = None;
            st.payload = None;
            self.bump_epoch();
        }
    }

    pub fn unlock(&self, master_password: &str) -> Result<(), String> {
        let env = {
            let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
            if st.payload.is_some() {
                return Ok(());
            }
            st.envelope
                .clone()
                .ok_or_else(|| "Autofill vault not initialized".to_string())?
        };
        if env.key_mode != "master" {
            return Err("Autofill vault does not use a master password".to_string());
        }
        let salt = b64_decode(&env.salt_b64).ok_or_else(|| "Invalid vault salt".to_string())?;
        let iv = b64_decode(&env.iv_b64).ok_or_else(|| "Invalid vault IV".to_string())?;
        let ct = b64_decode(&env.ciphertext_b64).ok_or_else(|| "Invalid vault data".to_string())?;
        let mac = b64_decode(&env.mac_b64).ok_or_else(|| "Invalid vault MAC".to_string())?;

        let mut derived =
            pbkdf2_hmac_sha256_32(master_password.as_bytes(), &salt, env.iterations.max(10_000));
        let pt = match decrypt_etm(&derived, &iv, &ct, &mac) {
            Ok(p) => p,
            Err(e) => {
                zeroize_bytes(&mut derived);
                return Err(e);
            }
        };
        let payload: AutofillPayload =
            serde_json::from_slice(&pt).map_err(|_| "Corrupted autofill vault contents".to_string())?;
        if let Ok(mut st) = self.inner.write() {
            st.master_key = Some(derived);
            st.address_count_cache = payload.addresses.len();
            st.card_count_cache = payload.cards.len();
            st.note_count_cache = payload.notes.len();
            st.auto_lock_minutes_cache = payload.settings.auto_lock_minutes;
            st.payload = Some(payload);
            st.last_activity_unix = now_unix();
        }
        self.bump_epoch();
        Ok(())
    }

    pub fn set_master_password(&self, current_pw: Option<&str>, new_pw: &str) -> Result<(), String> {
        let trimmed = new_pw.trim();
        if trimmed.len() < 8 {
            return Err("Master password must be at least 8 characters".to_string());
        }
        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (has_mp, is_locked) = {
            let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
            (st.has_master_password, st.payload.is_none())
        };
        if is_locked {
            return Err("Unlock autofill vault first".to_string());
        }
        if has_mp {
            self.verify_current_master_password(current_pw.unwrap_or(""))?;
        }
        let salt = random_bytes_16();
        let new_key = pbkdf2_hmac_sha256_32(trimmed.as_bytes(), &salt, PBKDF2_ITERATIONS);
        let env = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.clone().ok_or_else(|| "Vault is locked".to_string())?;
            let mut plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let (iv, ct, mac) = encrypt_etm(&new_key, &plain);
            zeroize_bytes(&mut plain);
            let env = AutofillEnvelope {
                version: VAULT_FILE_VERSION,
                key_mode: "master".to_string(),
                salt_b64: b64_encode(&salt),
                iterations: PBKDF2_ITERATIONS,
                wrapped_key_b64: String::new(),
                iv_b64: b64_encode(&iv),
                ciphertext_b64: b64_encode(&ct),
                mac_b64: b64_encode(&mac),
            };
            st.master_key = Some(new_key);
            st.has_master_password = true;
            st.key_mode = "master".to_string();
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
            env
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(())
    }

    pub fn remove_master_password(&self, current_pw: &str) -> Result<(), String> {
        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        {
            let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
            if st.payload.is_none() {
                return Err("Unlock autofill vault first".to_string());
            }
            if !st.has_master_password {
                return Ok(());
            }
        }
        self.verify_current_master_password(current_pw)?;
        let new_key = random_bytes_32();
        let (key_mode, wrapped_key_b64) = wrap_device_key(&new_key);
        let env = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.clone().ok_or_else(|| "Vault is locked".to_string())?;
            let mut plain = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
            let (iv, ct, mac) = encrypt_etm(&new_key, &plain);
            zeroize_bytes(&mut plain);
            let env = AutofillEnvelope {
                version: VAULT_FILE_VERSION,
                key_mode: key_mode.clone(),
                salt_b64: String::new(),
                iterations: 0,
                wrapped_key_b64,
                iv_b64: b64_encode(&iv),
                ciphertext_b64: b64_encode(&ct),
                mac_b64: b64_encode(&mac),
            };
            st.master_key = Some(new_key);
            st.has_master_password = false;
            st.key_mode = key_mode;
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
            env
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(())
    }

    fn verify_current_master_password(&self, pw: &str) -> Result<(), String> {
        let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
        let env = st
            .envelope
            .as_ref()
            .ok_or_else(|| "Autofill vault not initialized".to_string())?;
        let salt = b64_decode(&env.salt_b64).ok_or_else(|| "Invalid salt".to_string())?;
        let mut candidate = pbkdf2_hmac_sha256_32(pw.as_bytes(), &salt, env.iterations.max(10_000));
        let ok = st
            .master_key
            .as_ref()
            .map(|mk| ct_eq(mk, &candidate))
            .unwrap_or(false);
        zeroize_bytes(&mut candidate);
        if ok {
            Ok(())
        } else {
            Err("Current master password is incorrect".to_string())
        }
    }

    pub fn set_auto_lock_minutes(&self, minutes: u32) -> Result<u32, String> {
        let clean = match minutes {
            0 | 1 | 5 | 15 | 30 | 60 => minutes,
            _ => 15,
        };
        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let env = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            payload.settings.auto_lock_minutes = clean;
            st.auto_lock_minutes_cache = clean;
            st.last_activity_unix = now_unix();
            self.seal_payload_locked(&mut st)?
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(clean)
    }

    pub fn status(&self, addresses_enabled: bool, cards_enabled: bool) -> AutofillVaultStatus {
        let Ok(st) = self.inner.read() else {
            return AutofillVaultStatus {
                locked: true,
                has_master_password: false,
                key_mode: "unknown".to_string(),
                dpapi_active: false,
                address_count: 0,
                card_count: 0,
                note_count: 0,
                total_count: 0,
                auto_lock_minutes: default_auto_lock(),
                addresses_enabled,
                cards_enabled,
            };
        };
        let total = st.address_count_cache + st.card_count_cache + st.note_count_cache;
        AutofillVaultStatus {
            locked: st.payload.is_none(),
            has_master_password: st.has_master_password,
            key_mode: st.key_mode.clone(),
            dpapi_active: st.key_mode == "dpapi",
            address_count: st.address_count_cache,
            card_count: st.card_count_cache,
            note_count: st.note_count_cache,
            total_count: total,
            auto_lock_minutes: st.auto_lock_minutes_cache,
            addresses_enabled,
            cards_enabled,
        }
    }

    pub fn list_summary(
        &self,
        query: &str,
        addresses_enabled: bool,
        cards_enabled: bool,
    ) -> AutofillListView {
        self.check_auto_lock();
        let status = self.status(addresses_enabled, cards_enabled);
        if status.locked {
            return AutofillListView {
                status,
                addresses: Vec::new(),
                cards: Vec::new(),
                notes: Vec::new(),
            };
        }
        let q = query.trim().to_ascii_lowercase();
        let Ok(st) = self.inner.read() else {
            return AutofillListView {
                status,
                addresses: Vec::new(),
                cards: Vec::new(),
                notes: Vec::new(),
            };
        };
        let Some(payload) = st.payload.as_ref() else {
            return AutofillListView {
                status,
                addresses: Vec::new(),
                cards: Vec::new(),
                notes: Vec::new(),
            };
        };

        let mut addresses: Vec<AddressRecord> = payload
            .addresses
            .iter()
            .filter(|a| {
                q.is_empty()
                    || a.label.to_ascii_lowercase().contains(&q)
                    || a.full_name.to_ascii_lowercase().contains(&q)
                    || a.organization.to_ascii_lowercase().contains(&q)
                    || a.email.to_ascii_lowercase().contains(&q)
                    || a.street.to_ascii_lowercase().contains(&q)
                    || a.city.to_ascii_lowercase().contains(&q)
                    || a.country.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        addresses.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.updated_at_unix.cmp(&a.updated_at_unix))
        });

        let mut cards: Vec<CardSummary> = payload
            .cards
            .iter()
            .filter(|c| {
                q.is_empty()
                    || c.label.to_ascii_lowercase().contains(&q)
                    || c.cardholder_name.to_ascii_lowercase().contains(&q)
                    || c.brand.to_ascii_lowercase().contains(&q)
                    || c.last4.contains(&q)
            })
            .map(|c| CardSummary {
                id: c.id.clone(),
                label: c.label.clone(),
                cardholder_name: c.cardholder_name.clone(),
                brand: c.brand.clone(),
                last4: c.last4.clone(),
                exp_month: c.exp_month,
                exp_year: c.exp_year,
                has_cvv: !c.cvv.is_empty(),
                billing_zip: c.billing_zip.clone(),
                favorite: c.favorite,
                created_at_unix: c.created_at_unix,
                updated_at_unix: c.updated_at_unix,
            })
            .collect();
        cards.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.updated_at_unix.cmp(&a.updated_at_unix))
        });

        let mut notes: Vec<NoteSummary> = payload
            .notes
            .iter()
            .filter(|n| {
                q.is_empty()
                    || n.label.to_ascii_lowercase().contains(&q)
                    || n.category.to_ascii_lowercase().contains(&q)
            })
            .map(|n| NoteSummary {
                id: n.id.clone(),
                label: n.label.clone(),
                category: n.category.clone(),
                content_len: n.content.chars().count(),
                favorite: n.favorite,
                created_at_unix: n.created_at_unix,
                updated_at_unix: n.updated_at_unix,
            })
            .collect();
        notes.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.updated_at_unix.cmp(&a.updated_at_unix))
        });

        AutofillListView {
            status,
            addresses,
            cards,
            notes,
        }
    }

    pub fn upsert_address(&self, input: UpsertAddressInput) -> Result<AddressRecord, String> {
        let full_name = trim_cap(&input.full_name, MAX_SHORT);
        let street = trim_cap(&input.street, MAX_ADDR);
        let city = trim_cap(&input.city, MAX_SHORT);
        let country = trim_cap(&input.country, MAX_SHORT);
        if full_name.is_empty() && street.is_empty() {
            return Err("Full name or street address is required".to_string());
        }
        let label = {
            let l = trim_cap(&input.label, MAX_SHORT);
            if !l.is_empty() {
                l
            } else if !street.is_empty() {
                street.clone()
            } else {
                full_name.clone()
            }
        };
        let email = trim_cap(&input.email, MAX_EMAIL);
        let phone = trim_cap(&input.phone, 40);
        let organization = trim_cap(&input.organization, MAX_SHORT);
        let apartment = trim_cap(&input.apartment, MAX_SHORT);
        let state = trim_cap(&input.state, MAX_SHORT);
        let postal_code = trim_cap(&input.postal_code, 32);

        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (saved, env) = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let now = now_unix();
            let rec = if let Some(existing_id) = input.id.as_deref().filter(|s| !s.is_empty()) {
                if let Some(pos) = payload.addresses.iter().position(|a| a.id == existing_id) {
                    let a = &mut payload.addresses[pos];
                    a.label = label;
                    a.full_name = full_name;
                    a.organization = organization;
                    a.email = email;
                    a.phone = phone;
                    a.street = street;
                    a.apartment = apartment;
                    a.city = city;
                    a.state = state;
                    a.postal_code = postal_code;
                    a.country = country;
                    a.favorite = input.favorite;
                    a.updated_at_unix = now;
                    a.clone()
                } else {
                    return Err("Address not found".to_string());
                }
            } else {
                let rec = AddressRecord {
                    id: Uuid::new_v4().to_string(),
                    label,
                    full_name,
                    organization,
                    email,
                    phone,
                    street,
                    apartment,
                    city,
                    state,
                    postal_code,
                    country,
                    favorite: input.favorite,
                    created_at_unix: now,
                    updated_at_unix: now,
                };
                payload.addresses.push(rec.clone());
                rec
            };
            st.address_count_cache = payload.addresses.len();
            st.last_activity_unix = now;
            (rec, self.seal_payload_locked(&mut st)?)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(saved)
    }

    pub fn upsert_card(&self, input: UpsertCardInput) -> Result<CardSummary, String> {
        let cardholder_name = trim_cap(&input.cardholder_name, MAX_SHORT);
        if cardholder_name.is_empty() {
            return Err("Cardholder name is required".to_string());
        }
        if !(1..=12).contains(&input.exp_month) {
            return Err("Expiry month must be between 01 and 12".to_string());
        }
        let exp_year = normalize_exp_year(input.exp_year)?;
        let cvv_clean = normalize_digits(&input.cvv);
        if !cvv_clean.is_empty() && !(3..=4).contains(&cvv_clean.len()) {
            return Err("Security code (CVV) must be 3 or 4 digits".to_string());
        }
        let billing_zip = trim_cap(&input.billing_zip, 32);
        let digits_input = normalize_digits(&input.card_number);

        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (summary, env) = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let now = now_unix();

            let rec = if let Some(existing_id) = input.id.as_deref().filter(|s| !s.is_empty()) {
                let Some(pos) = payload.cards.iter().position(|c| c.id == existing_id) else {
                    return Err("Payment card not found".to_string());
                };
                let c = &mut payload.cards[pos];
                if !digits_input.is_empty() {
                    if !luhn_check(&digits_input) {
                        return Err("Card number failed validation check".to_string());
                    }
                    c.brand = detect_card_brand(&digits_input).to_string();
                    c.last4 = digits_input[digits_input.len() - 4..].to_string();
                    c.card_number = digits_input;
                }
                let label = trim_cap(&input.label, MAX_SHORT);
                c.label = if label.is_empty() {
                    format!("{} ••{}", c.brand, c.last4)
                } else {
                    label
                };
                c.cardholder_name = cardholder_name;
                c.exp_month = input.exp_month;
                c.exp_year = exp_year;
                if !cvv_clean.is_empty() {
                    c.cvv = cvv_clean;
                }
                c.billing_zip = billing_zip;
                c.favorite = input.favorite;
                c.updated_at_unix = now;
                c.clone()
            } else {
                if !luhn_check(&digits_input) {
                    return Err("Enter a valid card number (13–19 digits)".to_string());
                }
                let brand = detect_card_brand(&digits_input).to_string();
                let last4 = digits_input[digits_input.len() - 4..].to_string();
                let label = {
                    let l = trim_cap(&input.label, MAX_SHORT);
                    if l.is_empty() {
                        format!("{} ••{}", brand, last4)
                    } else {
                        l
                    }
                };
                let rec = CardRecord {
                    id: Uuid::new_v4().to_string(),
                    label,
                    cardholder_name,
                    card_number: digits_input,
                    brand,
                    last4,
                    exp_month: input.exp_month,
                    exp_year,
                    cvv: cvv_clean,
                    billing_zip,
                    favorite: input.favorite,
                    created_at_unix: now,
                    updated_at_unix: now,
                };
                payload.cards.push(rec.clone());
                rec
            };

            let summary = CardSummary {
                id: rec.id,
                label: rec.label,
                cardholder_name: rec.cardholder_name,
                brand: rec.brand,
                last4: rec.last4,
                exp_month: rec.exp_month,
                exp_year: rec.exp_year,
                has_cvv: !rec.cvv.is_empty(),
                billing_zip: rec.billing_zip,
                favorite: rec.favorite,
                created_at_unix: rec.created_at_unix,
                updated_at_unix: rec.updated_at_unix,
            };
            st.card_count_cache = payload.cards.len();
            st.last_activity_unix = now;
            (summary, self.seal_payload_locked(&mut st)?)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(summary)
    }

    pub fn upsert_note(&self, input: UpsertNoteInput) -> Result<NoteSummary, String> {
        let label = trim_cap(&input.label, MAX_SHORT);
        if label.is_empty() {
            return Err("Note title is required".to_string());
        }
        let content: String = input.content.chars().take(MAX_NOTE_CONTENT).collect();
        let category = sanitize_note_category(&input.category);

        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (summary, env) = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let now = now_unix();
            let rec = if let Some(existing_id) = input.id.as_deref().filter(|s| !s.is_empty()) {
                let Some(pos) = payload.notes.iter().position(|n| n.id == existing_id) else {
                    return Err("Secure note not found".to_string());
                };
                let n = &mut payload.notes[pos];
                n.label = label;
                n.category = category;
                n.content = content;
                n.favorite = input.favorite;
                n.updated_at_unix = now;
                n.clone()
            } else {
                let rec = SecureNoteRecord {
                    id: Uuid::new_v4().to_string(),
                    label,
                    category,
                    content,
                    favorite: input.favorite,
                    created_at_unix: now,
                    updated_at_unix: now,
                };
                payload.notes.push(rec.clone());
                rec
            };
            let summary = NoteSummary {
                id: rec.id,
                label: rec.label,
                category: rec.category,
                content_len: rec.content.chars().count(),
                favorite: rec.favorite,
                created_at_unix: rec.created_at_unix,
                updated_at_unix: rec.updated_at_unix,
            };
            st.note_count_cache = payload.notes.len();
            st.last_activity_unix = now;
            (summary, self.seal_payload_locked(&mut st)?)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(summary)
    }

    pub fn reveal_card(&self, id: &str) -> Result<CardSecretView, String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let c = payload
            .cards
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| "Payment card not found".to_string())?;
        Ok(CardSecretView {
            id: c.id.clone(),
            label: c.label.clone(),
            cardholder_name: c.cardholder_name.clone(),
            card_number: c.card_number.clone(),
            brand: c.brand.clone(),
            last4: c.last4.clone(),
            exp_month: c.exp_month,
            exp_year: c.exp_year,
            cvv: c.cvv.clone(),
            billing_zip: c.billing_zip.clone(),
            favorite: c.favorite,
        })
    }

    pub fn reveal_note(&self, id: &str) -> Result<NoteSecretView, String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let n = payload
            .notes
            .iter()
            .find(|n| n.id == id)
            .ok_or_else(|| "Secure note not found".to_string())?;
        Ok(NoteSecretView {
            id: n.id.clone(),
            label: n.label.clone(),
            category: n.category.clone(),
            content: n.content.clone(),
            favorite: n.favorite,
        })
    }

    pub fn address_fill_payload(&self, id: &str) -> Result<serde_json::Value, String> {
        self.check_auto_lock();
        let st = self.inner.read().map_err(|_| "Autofill vault lock poisoned")?;
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let a = payload
            .addresses
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| "Address not found".to_string())?;
        let (first_name, last_name) = match a.full_name.trim().split_once(' ') {
            Some((f, l)) => (f.trim(), l.trim()),
            None => (a.full_name.trim(), ""),
        };
        Ok(serde_json::json!({
            "fullName": a.full_name,
            "firstName": first_name,
            "lastName": last_name,
            "organization": a.organization,
            "email": a.email,
            "phone": a.phone,
            "street": a.street,
            "apartment": a.apartment,
            "city": a.city,
            "state": a.state,
            "postalCode": a.postal_code,
            "country": a.country
        }))
    }

    pub fn card_fill_payload(&self, id: &str) -> Result<serde_json::Value, String> {
        let c = self.reveal_card(id)?;
        let yy = format!("{:02}", c.exp_year % 100);
        let mm = format!("{:02}", c.exp_month);
        Ok(serde_json::json!({
            "cardholderName": c.cardholder_name,
            "cardNumber": c.card_number,
            "expMonth": mm,
            "expYear": format!("{}", c.exp_year),
            "expYearShort": yy,
            "expCombined": format!("{}/{}", mm, yy),
            "cvv": c.cvv,
            "billingZip": c.billing_zip
        }))
    }

    pub fn delete_item(&self, kind: &str, id: &str) -> Result<bool, String> {
        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (removed, env_opt) = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let (removed, addr_cnt, card_cnt, note_cnt) = {
                let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
                let removed = match kind {
                    "address" => {
                        let before = payload.addresses.len();
                        payload.addresses.retain(|a| a.id != id);
                        payload.addresses.len() != before
                    }
                    "card" => {
                        let before = payload.cards.len();
                        payload.cards.retain(|c| c.id != id);
                        payload.cards.len() != before
                    }
                    "note" => {
                        let before = payload.notes.len();
                        payload.notes.retain(|n| n.id != id);
                        payload.notes.len() != before
                    }
                    _ => return Err("Unknown autofill item type".to_string()),
                };
                (
                    removed,
                    payload.addresses.len(),
                    payload.cards.len(),
                    payload.notes.len(),
                )
            };
            if removed {
                st.address_count_cache = addr_cnt;
                st.card_count_cache = card_cnt;
                st.note_count_cache = note_cnt;
                st.last_activity_unix = now_unix();
                (true, Some(self.seal_payload_locked(&mut st)?))
            } else {
                (false, None)
            }
        };
        if let Some(env) = env_opt {
            self.write_envelope(&env)?;
            self.bump_epoch();
        }
        Ok(removed)
    }

    pub fn toggle_favorite(&self, kind: &str, id: &str) -> Result<bool, String> {
        let _guard = self.write_lock.lock().map_err(|_| "Autofill write lock poisoned")?;
        let (fav, env) = {
            let mut st = self.inner.write().map_err(|_| "Autofill vault lock poisoned")?;
            let payload = st.payload.as_mut().ok_or_else(|| "Vault is locked".to_string())?;
            let fav = match kind {
                "address" => {
                    let item = payload
                        .addresses
                        .iter_mut()
                        .find(|a| a.id == id)
                        .ok_or_else(|| "Address not found".to_string())?;
                    item.favorite = !item.favorite;
                    item.favorite
                }
                "card" => {
                    let item = payload
                        .cards
                        .iter_mut()
                        .find(|c| c.id == id)
                        .ok_or_else(|| "Payment card not found".to_string())?;
                    item.favorite = !item.favorite;
                    item.favorite
                }
                "note" => {
                    let item = payload
                        .notes
                        .iter_mut()
                        .find(|n| n.id == id)
                        .ok_or_else(|| "Secure note not found".to_string())?;
                    item.favorite = !item.favorite;
                    item.favorite
                }
                _ => return Err("Unknown autofill item type".to_string()),
            };
            st.last_activity_unix = now_unix();
            (fav, self.seal_payload_locked(&mut st)?)
        };
        self.write_envelope(&env)?;
        self.bump_epoch();
        Ok(fav)
    }

    pub fn touch_activity(&self) {
        if let Ok(mut st) = self.inner.write() {
            if st.payload.is_some() {
                st.last_activity_unix = now_unix();
            }
        }
    }

    fn seal_payload_locked(&self, st: &mut AutofillInner) -> Result<AutofillEnvelope, String> {
        let payload = st.payload.as_ref().ok_or_else(|| "Vault is locked".to_string())?;
        let mk = st.master_key.ok_or_else(|| "Vault key unavailable".to_string())?;
        let mut plain = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        let (iv, ct, mac) = encrypt_etm(&mk, &plain);
        zeroize_bytes(&mut plain);
        let prev = st.envelope.as_ref();
        let env = AutofillEnvelope {
            version: VAULT_FILE_VERSION,
            key_mode: st.key_mode.clone(),
            salt_b64: prev.map(|e| e.salt_b64.clone()).unwrap_or_default(),
            iterations: prev.map(|e| e.iterations).unwrap_or(0),
            wrapped_key_b64: prev.map(|e| e.wrapped_key_b64.clone()).unwrap_or_default(),
            iv_b64: b64_encode(&iv),
            ciphertext_b64: b64_encode(&ct),
            mac_b64: b64_encode(&mac),
        };
        st.envelope = Some(env.clone());
        Ok(env)
    }

    fn write_envelope(&self, env: &AutofillEnvelope) -> Result<(), String> {
        if let Some(parent) = self.storage_file.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let json = serde_json::to_vec(env).map_err(|e| e.to_string())?;
        let tmp_path = self.storage_file.with_file_name(format!(
            "{}.tmp",
            self.storage_file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("autofill_vault.json")
        ));
        fs::write(&tmp_path, &json).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp_path, &self.storage_file).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            e.to_string()
        })
    }
}

impl BrowserModule for AutofillStoreModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            id: "storage.autofill",
            name: "Encrypted Autofill Vault (Addresses, Cards & Notes)",
            version: APP_VERSION,
            dependencies: &["core.command_bus"],
            phase: ModulePhase::Initialized,
        }
    }

    fn on_init(&self, _registry: &ModuleRegistry) -> Result<(), String> {
        if self.storage_file.exists() {
            if let Ok(raw) = fs::read(&self.storage_file) {
                if let Ok(env) = serde_json::from_slice::<AutofillEnvelope>(&raw) {
                    if env.key_mode == "master" {
                        if let Ok(mut st) = self.inner.write() {
                            st.has_master_password = true;
                            st.key_mode = "master".to_string();
                            st.master_key = None;
                            st.payload = None;
                            st.envelope = Some(env);
                        }
                        self.bump_epoch();
                        return Ok(());
                    }
                    if let Some(mk) = unwrap_device_key(&env.key_mode, &env.wrapped_key_b64) {
                        if let (Some(iv), Some(ct), Some(mac)) = (
                            b64_decode(&env.iv_b64),
                            b64_decode(&env.ciphertext_b64),
                            b64_decode(&env.mac_b64),
                        ) {
                            if let Ok(mut pt) = decrypt_etm(&mk, &iv, &ct, &mac) {
                                let parsed = serde_json::from_slice::<AutofillPayload>(&pt);
                                zeroize_bytes(&mut pt);
                                if let Ok(payload) = parsed {
                                    if let Ok(mut st) = self.inner.write() {
                                        st.master_key = Some(mk);
                                        st.has_master_password = false;
                                        st.key_mode = env.key_mode.clone();
                                        st.address_count_cache = payload.addresses.len();
                                        st.card_count_cache = payload.cards.len();
                                        st.note_count_cache = payload.notes.len();
                                        st.auto_lock_minutes_cache =
                                            payload.settings.auto_lock_minutes;
                                        st.payload = Some(payload);
                                        st.envelope = Some(env);
                                        st.last_activity_unix = now_unix();
                                    }
                                    self.bump_epoch();
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
            }
        }
        // Initialize fresh encrypted vault protected by Windows DPAPI (or local key elsewhere)
        let mk = random_bytes_32();
        let (key_mode, wrapped_key_b64) = wrap_device_key(&mk);
        let default_payload = AutofillPayload::default();
        let mut plain = serde_json::to_vec(&default_payload).unwrap_or_else(|_| b"{}".to_vec());
        let (iv, ct, mac) = encrypt_etm(&mk, &plain);
        zeroize_bytes(&mut plain);
        let env = AutofillEnvelope {
            version: VAULT_FILE_VERSION,
            key_mode: key_mode.clone(),
            salt_b64: String::new(),
            iterations: 0,
            wrapped_key_b64,
            iv_b64: b64_encode(&iv),
            ciphertext_b64: b64_encode(&ct),
            mac_b64: b64_encode(&mac),
        };
        if let Ok(mut st) = self.inner.write() {
            st.master_key = Some(mk);
            st.has_master_password = false;
            st.key_mode = key_mode;
            st.address_count_cache = 0;
            st.card_count_cache = 0;
            st.note_count_cache = 0;
            st.auto_lock_minutes_cache = default_auto_lock();
            st.payload = Some(default_payload);
            st.envelope = Some(env.clone());
            st.last_activity_unix = now_unix();
        }
        let _ = self.write_envelope(&env);
        self.bump_epoch();
        Ok(())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
