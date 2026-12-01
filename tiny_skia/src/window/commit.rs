//! Committing a surface without a new buffer.
//!
//! A frame that changes nothing is not drawn or presented, but on Wayland the
//! surface must still be committed: the shell asks for a frame callback when
//! it requests a redraw and holds every later redraw until that callback
//! arrives, and a callback only comes with a commit. softbuffer commits only
//! along with a buffer, which would make the compositor re-upload and
//! re-composite an identical surface, so this commits the `wl_surface` on its
//! own.
use crate::graphics::compositor;

pub use platform::Committer;

#[cfg(all(
    feature = "wayland",
    unix,
    not(target_vendor = "apple"),
    not(target_os = "android")
))]
mod platform {
    use super::compositor;

    use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Proxy};

    /// A proxy of the window's `wl_surface`, made on first use.
    ///
    /// It does not own the surface: dropping it sends nothing. It must not
    /// outlive the window it was made from.
    #[derive(Default)]
    pub struct Committer(Option<Option<(Connection, WlSurface)>>);

    impl Committer {
        /// Commits the surface of `window`, if it is a Wayland one.
        pub fn commit(&mut self, window: &dyn compositor::Window) {
            if let Some((connection, surface)) =
                self.0.get_or_insert_with(|| proxy(window))
            {
                surface.commit();
                let _ = connection.flush();
            }
        }
    }

    fn proxy(
        window: &dyn compositor::Window,
    ) -> Option<(Connection, WlSurface)> {
        let RawDisplayHandle::Wayland(display) =
            window.display_handle().ok()?.as_raw()
        else {
            return None;
        };
        let RawWindowHandle::Wayland(handle) =
            window.window_handle().ok()?.as_raw()
        else {
            return None;
        };

        // SAFETY: both pointers come from the live handles of `window`, and
        // the proxy is dropped before it (see `Committer`). This is how
        // softbuffer reaches the same surface.
        #[allow(unsafe_code)]
        let (connection, id) = unsafe {
            let backend =
                wayland_backend::client::Backend::from_foreign_display(
                    display.display.as_ptr().cast(),
                );
            let id = wayland_backend::client::ObjectId::from_ptr(
                WlSurface::interface(),
                handle.surface.as_ptr().cast(),
            )
            .ok()?;

            (Connection::from_backend(backend), id)
        };
        let surface = WlSurface::from_id(&connection, id).ok()?;

        Some((connection, surface))
    }
}

#[cfg(not(all(
    feature = "wayland",
    unix,
    not(target_vendor = "apple"),
    not(target_os = "android")
)))]
mod platform {
    use super::compositor;

    /// Nothing to do: only Wayland holds redraws behind a commit.
    #[derive(Default)]
    pub struct Committer;

    impl Committer {
        pub fn commit(&mut self, _window: &dyn compositor::Window) {}
    }
}
