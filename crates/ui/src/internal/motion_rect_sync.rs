use std::{cell::RefCell, rc::Rc};

use crate::{app::Window, tree::NodeId};

pub(crate) fn ancestor_scroll_nodes(window: &Window, node: NodeId) -> Vec<NodeId> {
    std::iter::successors(window.parent(node), |&n| window.parent(n))
        .filter(|&n| window.scroll().get(n).is_some())
        .collect()
}

pub(crate) fn bind_motion_rect_sync(
    window: &mut Window,
    owner: NodeId,
    track: NodeId,
    sync_fn: impl FnMut(&mut Window) + 'static,
) {
    let cb: Rc<RefCell<dyn FnMut(&mut Window)>> = Rc::new(RefCell::new(sync_fn));
    let cb_lay = Rc::clone(&cb);
    window.on_layout_change(track, move |_, win| {
        if win.is_alive(owner) && win.is_alive(track) {
            (cb_lay.borrow_mut())(win);
        }
    });
    for anc in ancestor_scroll_nodes(window, track) {
        let cb_sc = Rc::clone(&cb);
        window.on_scroll_change_owned(anc, owner, move |_, win| {
            if win.is_alive(owner) && win.is_alive(track) {
                (cb_sc.borrow_mut())(win);
            }
        });
    }
}
