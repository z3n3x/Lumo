/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::borrow::Cow;

use gpui::{AssetSource, Pixels, Rgba, SharedString, Styled, Svg, svg};

pub struct Icons;

const FILES: &[(&str, &[u8])] = &[
    ("back", include_bytes!("../assets/icons/back.svg")),
    ("forward", include_bytes!("../assets/icons/forward.svg")),
    ("reload", include_bytes!("../assets/icons/reload.svg")),
    ("plus", include_bytes!("../assets/icons/plus.svg")),
    ("close", include_bytes!("../assets/icons/close.svg")),
    ("minimize", include_bytes!("../assets/icons/minimize.svg")),
    ("maximize", include_bytes!("../assets/icons/maximize.svg")),
    ("sparkle", include_bytes!("../assets/icons/sparkle.svg")),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
];

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find_map(|(name, bytes)| (*name == path).then_some(Cow::Borrowed(*bytes))))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter_map(|(name, _)| name.starts_with(path).then_some((*name).into()))
            .collect())
    }
}

pub fn icon(name: &'static str, size: Pixels, color: Rgba) -> Svg {
    svg().path(name).size(size).flex_none().text_color(color)
}
