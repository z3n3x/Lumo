/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Ownership of a Servo content process for the embedder's tab memory display.

use std::sync::Mutex;

use servo_base::id::WebViewId;

/// A reserved request on Servo's embedder-to-script evaluation channel. The
/// script thread handles it before evaluation. Web content never receives it.
pub const QUERY_EXCLUSIVE_PID: &str = "/* Lumo: query exclusive content process */";

enum Owner {
    Empty,
    One(WebViewId),
    Shared,
}

static OWNER: Mutex<Owner> = Mutex::new(Owner::Empty);

pub(crate) fn loading(view: WebViewId) {
    let Ok(mut owner) = OWNER.lock() else { return };
    match *owner {
        Owner::Empty => *owner = Owner::One(view),
        // A shared process can retain allocations after a tab closes.
        Owner::One(previous) if previous != view => *owner = Owner::Shared,
        _ => {}
    }
}

pub(crate) fn exclusive_pid(view: WebViewId) -> Option<u32> {
    let owner = OWNER.lock().ok()?;
    matches!(*owner, Owner::One(id) if id == view).then(std::process::id)
}
