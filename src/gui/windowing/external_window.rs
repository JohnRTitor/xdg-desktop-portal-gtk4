use {
    super::{
        wayland::set_wayland_parent, window_identifier::WindowIdentifier, x11::set_x11_parent,
    },
    gdk4_wayland::WaylandDisplay,
    gdk4_x11::X11Display,
    gtk4::{
        Widget, Window, gdk,
        prelude::{Cast, GtkWindowExt, IsA, WidgetExt},
    },
};

/// Configures the window to act as a proper dialog for the requesting application.
///
/// This method handles:
/// 1. Setting the `activation_token` to guarantee focus transfer if provided.
/// 2. Establishing a modal `transient` parent relationship via Wayland or X11 backends.
///
/// Note: This method must be called **before** the widget is realized if the window
/// display needs to be changed (e.g., for the XWayland fallback).
pub fn setup_window<W: IsA<Window> + IsA<Widget>>(
    window: &W,
    parent_handle: &str,
    activation_token: Option<&str>,
) {
    if let Some(token) = activation_token {
        window.set_startup_id(token);
    }

    if parent_handle.is_empty() {
        return;
    }

    let Some(identifier) = WindowIdentifier::parse(parent_handle) else {
        tracing::debug!(
            parent_handle,
            "Invalid parent window handle; dialog will be unparented"
        );
        return;
    };

    let Some(default_display) = gdk::Display::default() else {
        tracing::warn!("No default display found for window setup");
        return;
    };
    let is_wayland_display = default_display.downcast_ref::<WaylandDisplay>().is_some();
    let is_x11_display = default_display.downcast_ref::<X11Display>().is_some();

    match identifier {
        WindowIdentifier::Wayland(handle) => {
            if is_wayland_display {
                window.realize();
                set_wayland_parent(window.upcast_ref::<Widget>(), &handle);
            } else {
                tracing::debug!(
                    "Wayland parent handle provided but portal is not running on Wayland."
                );
            }
        }
        WindowIdentifier::X11(xid) => {
            if is_x11_display {
                window.realize();
                set_x11_parent(window.upcast_ref::<Widget>(), xid);
            } else if is_wayland_display {
                // Don't move the dialog to an X11 display: GTK's global Wayland
                // input context would get the X11 display on focus-in and crash.
                // Leave the dialog on Wayland, unparented.
                tracing::debug!(
                    "X11 parent handle provided while the portal runs on Wayland; keeping the dialog on Wayland"
                );
            } else {
                tracing::debug!("X11 parent handle provided but portal backend is unsupported.");
            }
        }
    }
}
