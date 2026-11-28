use {
    crate::gui::{PortalDispatcher, UiError, UiProxy},
    gtk4::{
        Align, Box as GtkBox, Button, Entry, Image, Label, Orientation,
        glib::{self, MainContext},
        prelude::{BoxExt, ButtonExt, EditableExt, GtkWindowExt, WidgetExt},
    },
    rust_i18n::t,
    std::{borrow::Cow, path::Path},
    tokio::sync::oneshot::Receiver as OneshotReceiver,
};

pub struct AccountUi {
    pub app_id: String,
    pub parent_window: String,
    pub activation_token: Option<String>,
    pub user_name: String,
    pub real_name: String,
    pub icon_file: String,
    pub reason: Option<String>,
}

pub struct AccountResult {
    pub user_name: String,
    pub real_name: String,
    pub image: String,
}

impl AccountUi {
    pub async fn run(self, proxy: &UiProxy) -> Result<AccountResult, UiError> {
        crate::gui::run_ui_task(
            proxy,
            |send, context, close_on_close| self.run_impl(send, context, close_on_close),
            || UiError::Closed,
        )
        .await
    }

    fn run_impl(
        self,
        send: crate::gui::UiDispatcher<Result<AccountResult, UiError>>,
        context: MainContext,
        close_on_close: OneshotReceiver<()>,
    ) {
        let title = t!("share_information");
        let subtitle: Cow<'_, str> = match &self.reason {
            Some(reason) => format!(
                "{} ({})",
                t!("application_wants_to_access_information"),
                reason
            )
            .into(),
            None => t!("application_wants_to_access_information"),
        };
        let dialog = crate::gui::dialog::CustomDialog::new(&title, true);

        let cancel_button = Button::with_label(&t!("deny_action"));
        let ok_button = Button::with_label(&t!("share_action"));
        ok_button.add_css_class("suggested-action");

        dialog.action_area.append(&cancel_button);
        dialog.action_area.append(&ok_button);

        let subtitle_lbl = Label::new(Some(&subtitle));
        subtitle_lbl.add_css_class("title-2");
        subtitle_lbl.set_halign(Align::Start);
        dialog.content_area.append(&subtitle_lbl);

        let hbox = GtkBox::new(Orientation::Horizontal, crate::gui::DEFAULT_SPACING);
        hbox.set_margin_top(crate::gui::ELEMENT_MARGIN);
        dialog.content_area.append(&hbox);

        let image = if !self.icon_file.is_empty() && Path::new(&self.icon_file).exists() {
            Image::from_file(&self.icon_file)
        } else {
            Image::from_icon_name("avatar-default")
        };
        image.set_pixel_size(64);
        hbox.append(&image);

        let vbox = GtkBox::new(Orientation::Vertical, 6);
        hbox.append(&vbox);

        let real_name_entry = Entry::new();
        real_name_entry.set_text(&self.real_name);
        vbox.append(&real_name_entry);

        let user_name_entry = Entry::new();
        user_name_entry.set_text(&self.user_name);
        vbox.append(&user_name_entry);

        // `self` is owned and `icon_file` is not read again below, so move it
        // out rather than cloning. The later uses only touch `parent_window`
        // and `activation_token`, which are separate fields.
        let icon_file = self.icon_file;

        let window = dialog.window.clone();

        let send_close = send.clone();
        window.connect_close_request(move |_| {
            let _ = send_close.dispatch(Err(UiError::Rejected));
            glib::Propagation::Proceed
        });

        let send_cancel = send.clone();
        cancel_button.connect_clicked(glib::clone!(
            #[weak]
            window,
            move |_| {
                let _ = send_cancel.dispatch(Err(UiError::Rejected));
                window.close();
            }
        ));

        let send_ok = send.clone();
        ok_button.connect_clicked(glib::clone!(
            #[weak]
            window,
            #[weak]
            user_name_entry,
            #[weak]
            real_name_entry,
            move |_| {
                // AccountsService may supply a plain path; convert it to a
                // file:// URI as required by the portal specification.
                let image_uri = if !icon_file.is_empty() {
                    if let Ok(uri) = glib::filename_to_uri(&icon_file, None) {
                        uri.into()
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                // The user can edit their name in the entries before sharing,
                // so we return the contents of the Entry widgets rather than
                // the original self.user_name / self.real_name.
                let res = Ok(AccountResult {
                    user_name: user_name_entry.text().into(),
                    real_name: real_name_entry.text().into(),
                    image: image_uri,
                });
                let _ = send_ok.dispatch(res);
                window.close();
            }
        ));

        crate::gui::windowing::external_window::setup_window(
            &window,
            &self.parent_window,
            self.activation_token.as_deref(),
        );

        window.show();
        context.spawn_local(async move {
            let _ = close_on_close.await;
            window.close();
        });
    }
}
