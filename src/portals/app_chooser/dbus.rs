use {
    super::gui::AppChooserUi,
    crate::{
        core::{request::run_request, response::Response},
        gui::UiProxy,
        locking::UnpoisonedMutex,
    },
    std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    },
    tokio::sync::mpsc,
    zbus::{
        DeserializeDict, ObjectServer, OwnedObjectPath, SerializeDict, Type, fdo, interface,
        message::Header,
    },
};

#[derive(DeserializeDict, Type, Debug)]
#[zbus(signature = "dict")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "This DeserializeDict type mirrors the spec-defined ChooseApplication options keys; some keys are deserialized for wire-contract fidelity but never read outside unit tests."
    )
)]
pub struct ChooseApplicationOptions {
    #[expect(
        dead_code,
        reason = "Spec-defined `last_choice` key in the ChooseApplication options dict; retained for wire-contract fidelity even though this backend does not use it."
    )]
    last_choice: Option<String>,
    modal: Option<bool>,
    content_type: Option<String>,
    uri: Option<String>,
    filename: Option<String>,
    activation_token: Option<String>,
}

#[derive(SerializeDict, Type, Debug, Default)]
#[zbus(signature = "dict")]
pub struct ChooseApplicationResults {
    choice: Option<String>,
    activation_token: Option<String>,
}

const CHANNEL_BUFFER_SIZE: usize = 10;

/// D-Bus interface wrapper for the AppChooser portal.
///
/// This struct manages active app chooser dialogs. It maintains a mapping
/// between the D-Bus object path of the request and a channel sender that
/// pipes dynamically discovered application choices to the GTK frontend.
pub struct AppChooser {
    proxy: UiProxy,
    /// The AppChooser portal allows the frontend to update the list of choices
    /// while the dialog is open (e.g., if it finds new apps). We maintain a map
    /// of active request handles to channel senders so we can pipe these updates
    /// to the running GTK dialogs.
    ///
    /// # Threading & Locking
    ///
    /// A `std::sync::Mutex` is sufficient here (rather than RwLock or Tokio Mutex)
    /// because insertion and removal only happen during setup and teardown, and
    /// we do not hold the lock across `.await` points.
    active_dialogs: Arc<Mutex<HashMap<OwnedObjectPath, mpsc::Sender<Vec<String>>>>>,
    session_manager: crate::core::session_manager::SessionManager,
}

impl AppChooser {
    pub fn new(
        proxy: &UiProxy,
        session_manager: crate::core::session_manager::SessionManager,
    ) -> Self {
        Self {
            proxy: proxy.clone(),
            active_dialogs: Arc::new(Mutex::new(HashMap::new())),
            session_manager,
        }
    }

    async fn choose_application_impl(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        choices: Vec<String>,
        options: ChooseApplicationOptions,
    ) -> Response<ChooseApplicationResults> {
        // Guard pattern: Ensures that the dialog is removed from the `active_dialogs` map
        // when this method exits, regardless of whether it returned successfully, was cancelled,
        // or panicked. This prevents a memory leak of stale handles.
        struct ActiveDialogGuard {
            active_dialogs: Arc<Mutex<HashMap<OwnedObjectPath, mpsc::Sender<Vec<String>>>>>,
            handle: OwnedObjectPath,
        }

        impl Drop for ActiveDialogGuard {
            fn drop(&mut self) {
                let mut lock = self.active_dialogs.unpoisoned_lock();
                lock.remove(&self.handle);
            }
        }

        let (update_sender, update_receiver) = mpsc::channel(CHANNEL_BUFFER_SIZE);

        // The map key and the guard each need an owned handle: clone one for the
        // guard and move the parameter into the map, so no third handle exists.
        let _guard = ActiveDialogGuard {
            active_dialogs: self.active_dialogs.clone(),
            handle: handle.clone(),
        };

        {
            let mut lock = self.active_dialogs.unpoisoned_lock();
            lock.insert(handle, update_sender);
        }

        let ui = AppChooserUi {
            app_id,
            parent_window,
            activation_token: options.activation_token.clone(),
            title: rust_i18n::t!("choose_an_application").into(),
            choices,
            filename: options.filename,
            content_type: options.content_type,
        };

        let res = ui.run(&self.proxy, update_receiver).await;

        match res {
            Ok(result) => {
                let res = ChooseApplicationResults {
                    choice: Some(result.choice),
                    activation_token: result.activation_token.or(options.activation_token),
                };
                Response::success(res)
            }
            Err(e) => Response::from_ui_error(e),
        }
    }
}

/// The D-Bus interface implementation for `org.freedesktop.impl.portal.AppChooser`.
///
/// This portal provides a UI for the user to select an application to open a file
/// or handle a specific content type.
#[interface(name = "org.freedesktop.impl.portal.AppChooser")]
impl AppChooser {
    #[expect(
        clippy::too_many_arguments,
        reason = "ChooseApplication in https://github.com/flatpak/xdg-desktop-portal/tree/main/data/org.freedesktop.impl.portal.AppChooser.xml fixes five wire in-args (o, s, s, as, a{sv}); the handler also takes #[zbus(header)] and #[zbus(object_server)] arguments, so this Rust function exceeds clippy's 7-argument limit."
    )]
    #[zbus(name = "ChooseApplication")]
    #[tracing::instrument(skip_all, fields(app_id = %app_id, handle = %handle.as_str()))]
    async fn choose_application(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        choices: Vec<String>,
        options: ChooseApplicationOptions,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<Response<ChooseApplicationResults>, fdo::Error> {
        // `Header::sender()` borrows from the message, which outlives this
        // method, so hand the borrowed `&str` straight to `run_request` instead
        // of allocating a `String` for it.
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::Failed("Missing sender".into()))?
            .as_str();
        Ok(run_request(
            server,
            self.session_manager.clone(),
            &app_id,
            sender,
            handle.clone(),
            self.choose_application_impl(handle, app_id.clone(), parent_window, choices, options),
        )
        .await)
    }

    #[zbus(name = "UpdateChoices")]
    async fn update_choices(
        &self,
        handle: OwnedObjectPath,
        choices: Vec<String>,
    ) -> fdo::Result<()> {
        tracing::debug!("UpdateChoices called for handle: {}", handle.as_str());
        // A handle with no live dialog means the frontend and the backend have
        // lost track of each other. Say so instead of reporting success, which
        // hid exactly this desynchronisation.
        //
        // The contract does not say which error an unknown handle gets, so this
        // is a judgement call: `InvalidArgs` is the honest one, because the
        // handle the caller passed is not usable and there is nothing to update.
        // Reporting a false success instead leaves the frontend waiting on a
        // dialog that will never receive the new choices, with no indication
        // that anything went wrong.
        //
        // The sender is cloned out under the lock rather than held across the
        // send, and `send` is awaited rather than `try_send` so a slow GTK
        // thread cannot make the frontend's update silently disappear.
        let sender = self
            .active_dialogs
            .unpoisoned_lock()
            .get(&handle)
            .cloned()
            .ok_or_else(|| {
                fdo::Error::InvalidArgs(format!("No live dialog for {}", handle.as_str()))
            })?;

        sender
            .send(choices)
            .await
            .map_err(|_| fdo::Error::InvalidArgs("The chooser dialog went away".into()))
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        gtk4::glib::MainContext,
        tokio::sync::mpsc::unbounded_channel,
        zbus::{Connection, Type},
    };

    #[test]
    fn test_choose_application_options_signature() {
        assert_eq!(ChooseApplicationOptions::SIGNATURE, "a{sv}");
    }

    #[test]
    fn test_choose_application_results_signature() {
        assert_eq!(ChooseApplicationResults::SIGNATURE, "a{sv}");
    }

    #[tokio::test]
    async fn test_update_choices_sends_message() {
        let proxy = UiProxy {
            context: MainContext::default(),
            sender: unbounded_channel().0,
        };
        let Ok(conn) = Connection::session().await else {
            return;
        };
        let chooser = AppChooser::new(
            &proxy,
            crate::core::session_manager::SessionManager::new(conn, 10),
        );
        let (sender, mut receiver) = mpsc::channel(1);

        let path = OwnedObjectPath::try_from("/test/handle").unwrap();

        {
            let mut lock = chooser.active_dialogs.unpoisoned_lock();
            lock.insert(path.clone(), sender);
        }
        let choices = vec!["choice1".into(), "choice2".into()];

        let res = chooser.update_choices(path, choices.clone()).await;
        assert!(res.is_ok());

        let received = receiver.try_recv().unwrap();
        assert_eq!(received, choices);
    }

    #[tokio::test]
    async fn test_update_choices_unknown_handle() {
        let proxy = UiProxy {
            context: MainContext::default(),
            sender: unbounded_channel().0,
        };
        let Ok(conn) = Connection::session().await else {
            return;
        };
        let chooser = AppChooser::new(
            &proxy,
            crate::core::session_manager::SessionManager::new(conn, 10),
        );
        let path = OwnedObjectPath::try_from("/unknown/handle").unwrap();

        // A handle with no live dialog must be reported, not silently accepted:
        // returning success here is what hid frontend/backend desynchronisation.
        let res = chooser.update_choices(path, vec![]).await;
        assert!(
            res.is_err(),
            "UpdateChoices must fail for a handle with no live dialog"
        );
    }

    #[test]
    fn test_choose_application_options_deserialize() {
        use {
            std::collections::HashMap,
            zbus::{
                Variant,
                wire::{self, Endian, serialized::Context},
            },
        };

        let mut dict = HashMap::new();
        dict.insert("modal", Variant::from(true));
        dict.insert("uri", Variant::from("file:///tmp/test.txt"));

        let ctxt = Context::new(Endian::Little, 0);
        let encoded = wire::to_bytes(ctxt, &dict).unwrap();
        let options: ChooseApplicationOptions = encoded.deserialize().unwrap().0;

        assert_eq!(options.modal, Some(true));
        assert_eq!(options.uri.as_deref(), Some("file:///tmp/test.txt"));
    }

    #[test]
    fn test_choose_application_results_serialize() {
        use {
            std::collections::HashMap,
            zbus::{
                Variant,
                wire::{self, Endian, serialized::Context},
            },
        };

        let results = ChooseApplicationResults {
            choice: Some("app.desktop".into()),
            activation_token: Some("token123".into()),
        };

        let ctxt = Context::new(Endian::Little, 0);
        let encoded = wire::to_bytes(ctxt, &results).unwrap();
        let decoded: HashMap<String, Variant> = encoded.deserialize().unwrap().0;

        assert_eq!(
            decoded.get("choice").unwrap().try_clone().unwrap(),
            Variant::from("app.desktop")
        );
        assert_eq!(
            decoded
                .get("activation_token")
                .unwrap()
                .try_clone()
                .unwrap(),
            Variant::from("token123")
        );
    }
}
