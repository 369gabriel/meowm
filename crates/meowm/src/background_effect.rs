//! ext-background-effect-v1: a surface says which part of it wants the
//! blurred background behind it.
//!
//! Whether a surface is blurred at all is still up to the config
//! (`[[layer_rule]] blur`, the `[shell]` settings); a region only narrows
//! where, each of its rectangles rounded by the rule's `corner_radius`.
//! meowm-shell gives one for its notification popups, so the gaps between
//! the cards stay clear.

use std::sync::atomic::{AtomicBool, Ordering};

use smithay::{
    reexports::{
        wayland_protocols::ext::background_effect::v1::server::{
            ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
            ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, Weak,
            backend::ClientId, protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Rectangle},
    wayland::compositor::{
        Cacheable, RectangleKind, RegionAttributes, get_region_attributes, with_states,
    },
};

use crate::state::State;

const VERSION: u32 = 1;

pub fn init(dh: &DisplayHandle) {
    dh.create_global::<State, ExtBackgroundEffectManagerV1, _>(VERSION, ());
}

/// A surface's blur region, double-buffered. `None`: none given (the
/// whole surface, if blurred).
#[derive(Debug, Clone, Default)]
struct BlurRegion(Option<RegionAttributes>);

impl Cacheable for BlurRegion {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// Marks a surface that has an effect object, which it may have only one
/// of at a time.
#[derive(Default)]
struct HasEffect(AtomicBool);

/// Where to blur behind `surface`, in its own coordinates, cut to
/// `bounds`; `None` when it gave no region.
pub fn blur_rects(
    surface: &WlSurface,
    bounds: Rectangle<i32, Logical>,
) -> Option<Vec<Rectangle<i32, Logical>>> {
    if !surface.is_alive() {
        return None;
    }
    let region = with_states(surface, |s| {
        s.cached_state.get::<BlurRegion>().current().0.clone()
    })?;
    Some(rects(&region, bounds))
}

/// A region's rectangles, added and subtracted in order, cut to `bounds`.
fn rects(
    region: &RegionAttributes,
    bounds: Rectangle<i32, Logical>,
) -> Vec<Rectangle<i32, Logical>> {
    let mut out: Vec<Rectangle<i32, Logical>> = Vec::new();
    for &(kind, rect) in &region.rects {
        match kind {
            RectangleKind::Add => out.extend(rect.intersection(bounds)),
            RectangleKind::Subtract => {
                out = out
                    .into_iter()
                    .flat_map(|r| r.subtract_rect(rect))
                    .collect();
            }
        }
    }
    out
}

fn set_pending(surface: &WlSurface, region: Option<RegionAttributes>) {
    if surface.is_alive() {
        with_states(surface, |s| {
            s.cached_state.get::<BlurRegion>().pending().0 = region;
        });
    }
}

impl GlobalDispatch<ExtBackgroundEffectManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        manager.capabilities(Capability::Blur);
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        manager: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_background_effect_manager_v1::Request;
        match request {
            Request::GetBackgroundEffect { id, surface } => {
                let taken = with_states(&surface, |s| {
                    s.data_map.insert_if_missing_threadsafe(HasEffect::default);
                    s.data_map
                        .get::<HasEffect>()
                        .is_some_and(|h| h.0.swap(true, Ordering::Relaxed))
                });
                if taken {
                    manager.post_error(
                        ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                        "the surface already has a background effect object",
                    );
                    return;
                }
                data_init.init(id, surface.downgrade());
            }
            Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, Weak<WlSurface>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        effect: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        surface: &Weak<WlSurface>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_background_effect_surface_v1::Request;
        match request {
            Request::SetBlurRegion { region } => {
                let Ok(surface) = surface.upgrade() else {
                    effect.post_error(
                        ext_background_effect_surface_v1::Error::SurfaceDestroyed,
                        "the surface has been destroyed",
                    );
                    return;
                };
                set_pending(&surface, region.as_ref().map(get_region_attributes));
            }
            Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        _state: &mut Self,
        _client: ClientId,
        _effect: &ExtBackgroundEffectSurfaceV1,
        surface: &Weak<WlSurface>,
    ) {
        // The region goes on the next commit; another object may be made.
        if let Ok(surface) = surface.upgrade() {
            set_pending(&surface, None);
            with_states(&surface, |s| {
                if let Some(h) = s.data_map.get::<HasEffect>() {
                    h.0.store(false, Ordering::Relaxed);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn regions_add_subtract_and_stay_inside() {
        let bounds = r(0, 0, 100, 100);
        let region = RegionAttributes {
            rects: vec![
                (RectangleKind::Add, r(0, 0, 100, 40)),
                (RectangleKind::Add, r(0, 48, 100, 80)),
                (RectangleKind::Subtract, r(0, 0, 10, 10)),
            ],
        };
        let out = rects(&region, bounds);
        // The second card is cut at the bottom edge.
        assert!(out.contains(&r(0, 48, 100, 52)));
        // The gap between the cards and the subtracted corner aren't blurred.
        let covered = |x, y| out.iter().any(|o| o.contains((x, y)));
        assert!(covered(50, 20));
        assert!(!covered(50, 44));
        assert!(!covered(5, 5));
        assert!(covered(15, 5));
        assert!(rects(&RegionAttributes::default(), bounds).is_empty());
    }
}
