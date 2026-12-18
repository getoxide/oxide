use std::collections::HashMap;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::diag;
use crate::secrets::SecretError;

const BUS_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_IFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_IFACE: &str = "org.freedesktop.Secret.Item";
const SESSION_IFACE: &str = "org.freedesktop.Secret.Session";

fn connect_service() -> Result<(Connection, Proxy<'static>, OwnedObjectPath), SecretError> {
    let conn = Connection::session().map_err(|error| {
        SecretError::Unavailable(format!(
            "No unlocked Linux Secret Service keyring is available (D-Bus session unavailable: {error}). Unlock your keyring or use SSH key authentication."
        ))
    })?;
    let service = Proxy::new(&conn, BUS_NAME, SERVICE_PATH, SERVICE_IFACE).map_err(|error| {
        SecretError::Unavailable(format!(
            "Linux Secret Service D-Bus proxy failed: {error}. Unlock your keyring or use SSH key authentication."
        ))
    })?;
    let (_, session_path): (OwnedValue, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Value::from("")))
        .map_err(|error| {
            SecretError::Unavailable(format!(
                "No unlocked Linux Secret Service keyring is available ({error}). Unlock your keyring or use SSH key authentication."
            ))
        })?;
    Ok((conn, service, session_path))
}

fn close_session(conn: &Connection, session_path: &OwnedObjectPath) {
    if let Ok(session) = Proxy::new(conn, BUS_NAME, session_path.as_str(), SESSION_IFACE) {
        diag::best_effort::<(), _>("close Secret Service session", session.call("Close", &()));
    }
}

fn default_collection(
    conn: &Connection,
    service: &Proxy<'_>,
) -> Result<OwnedObjectPath, SecretError> {
    let path: OwnedObjectPath = service.call("ReadAlias", &("default",)).map_err(|error| {
        SecretError::Unavailable(format!(
            "Could not access Linux Secret Service default keyring: {error}."
        ))
    })?;
    if path.as_str() == "/" {
        return Err(SecretError::Unavailable(
            "No default Linux Secret Service keyring collection is available. Unlock your keyring or use SSH key authentication.".to_owned(),
        ));
    }
    let locked: bool = {
        let collection =
            Proxy::new(conn, BUS_NAME, path.as_str(), COLLECTION_IFACE).map_err(|error| {
                SecretError::Unavailable(format!(
                    "Could not open Secret Service collection: {error}."
                ))
            })?;
        collection.get_property("Locked").map_err(|error| {
            SecretError::Unavailable(format!(
                "Could not inspect Secret Service keyring lock state: {error}."
            ))
        })?
    };
    if locked {
        let (unlocked, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = service
            .call("Unlock", &(vec![path.as_ref()],))
            .map_err(|error| {
                SecretError::Unavailable(format!(
                    "Linux Secret Service keyring is locked ({error}). Unlock your keyring or use SSH key authentication."
                ))
            })?;
        if prompt.as_str() != "/" || unlocked.is_empty() {
            return Err(SecretError::Unavailable(
                "Linux Secret Service keyring is locked. Unlock your keyring or use SSH key authentication.".to_owned(),
            ));
        }
    }
    Ok(path)
}

fn attributes<'a>(service: &'a str, account: &'a str) -> HashMap<&'a str, &'a str> {
    HashMap::from([
        ("application", "oxide"),
        ("service", service),
        ("account", account),
    ])
}

pub fn store(service: &str, account: &str, secret: &str) -> Result<(), SecretError> {
    let (conn, svc, session_path) = connect_service()?;
    let result = (|| {
        let collection_path = default_collection(&conn, &svc)?;
        let collection = Proxy::new(&conn, BUS_NAME, collection_path.as_str(), COLLECTION_IFACE)
            .map_err(|error| {
                SecretError::Failed(format!("Secret Service collection proxy: {error}"))
            })?;
        let attrs = attributes(service, account);
        let label = format!("Oxide: {service}/{account}");
        let mut props: HashMap<&str, Value<'_>> = HashMap::new();
        props.insert(
            "org.freedesktop.Secret.Item.Label",
            Value::from(label.as_str()),
        );
        props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));
        let secret_tuple: (ObjectPath<'_>, Vec<u8>, Vec<u8>, &str) = (
            session_path.as_ref(),
            Vec::new(),
            secret.as_bytes().to_vec(),
            "text/plain",
        );
        let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
            .call("CreateItem", &(props, secret_tuple, true))
            .map_err(|error| {
                SecretError::Failed(format!("Failed to store secret in Secret Service: {error}"))
            })?;
        if prompt.as_str() != "/" {
            return Err(SecretError::Unavailable(
                "Linux Secret Service keyring requires interactive unlock. Unlock your keyring or use SSH key authentication.".to_owned(),
            ));
        }
        Ok(())
    })();
    close_session(&conn, &session_path);
    result
}

pub fn load(service: &str, account: &str) -> Result<Option<String>, SecretError> {
    let (conn, svc, session_path) = connect_service()?;
    let result = (|| {
        let attrs = attributes(service, account);
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            svc.call("SearchItems", &(attrs,)).map_err(|error| {
                SecretError::Unavailable(format!(
                    "Failed to search Linux Secret Service keyring: {error}"
                ))
            })?;
        let item_path = if let Some(path) = unlocked.into_iter().next() {
            path
        } else if !locked.is_empty() {
            let refs: Vec<ObjectPath<'_>> = locked.iter().map(|p| p.as_ref()).collect();
            let (now_unlocked, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
                svc.call("Unlock", &(refs,)).map_err(|error| {
                    SecretError::Unavailable(format!(
                        "Linux Secret Service keyring item is locked ({error})."
                    ))
                })?;
            if prompt.as_str() != "/" {
                return Err(SecretError::Unavailable(
                    "Linux Secret Service keyring is locked. Unlock your keyring or use SSH key authentication.".to_owned(),
                ));
            }
            let Some(path) = now_unlocked.into_iter().next() else {
                return Err(SecretError::Unavailable(
                    "Linux Secret Service keyring is locked. Unlock your keyring or use SSH key authentication.".to_owned(),
                ));
            };
            path
        } else {
            return Ok(None);
        };

        let item = Proxy::new(&conn, BUS_NAME, item_path.as_str(), ITEM_IFACE)
            .map_err(|error| SecretError::Failed(format!("Secret Service item proxy: {error}")))?;
        let (_session, _params, value, _content_type): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
            item.call("GetSecret", &(session_path.as_ref(),))
                .map_err(|error| {
                    SecretError::Failed(format!(
                        "Failed to read secret from Secret Service: {error}"
                    ))
                })?;
        String::from_utf8(value).map(Some).map_err(|error| {
            SecretError::Failed(format!("Secret Service value is not UTF-8: {error}"))
        })
    })();
    close_session(&conn, &session_path);
    result
}

pub fn delete(service: &str, account: &str) -> Result<(), SecretError> {
    let (conn, svc, session_path) = connect_service()?;
    let result = (|| {
        let attrs = attributes(service, account);
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            svc.call("SearchItems", &(attrs,)).map_err(|error| {
                SecretError::Unavailable(format!(
                    "Failed to search Linux Secret Service keyring: {error}"
                ))
            })?;
        for path in unlocked.into_iter().chain(locked) {
            let item = Proxy::new(&conn, BUS_NAME, path.as_str(), ITEM_IFACE).map_err(|error| {
                SecretError::Failed(format!("Secret Service item proxy: {error}"))
            })?;
            let _prompt: OwnedObjectPath = item.call("Delete", &()).map_err(|error| {
                SecretError::Failed(format!(
                    "Failed to delete secret from Secret Service: {error}"
                ))
            })?;
        }
        Ok(())
    })();
    close_session(&conn, &session_path);
    result
}
