//! Optional access to the application's existing `rs_lvgl` native provider.
//! This module registers no display, input device, executor or second LVGL.
use crate::{TreeSource, UiNode};
use core::{marker::PhantomData, ptr::NonNull};
use escope_protocol::Status;
use rs_lvgl_sys as sys;

// SAFETY: the generated classifier references only class descriptors exported
// by the effective native provider. Its caller guarantees a live object and
// exclusive UI-thread access for the complete read.
include!(concat!(env!("OUT_DIR"), "/native_kind.rs"));

/// A bounded native tree walk. All access remains on the constructing thread.
/// Call changed after updates and before serving the next tree request.
///
/// Reports configured widget classes and plain-object row/column/grid layouts.
/// Names are empty; View keys and component metadata require a TreeSource
/// supplied by the application. IDs are scoped to a session and revision.
pub struct NativeTree<const N: usize> {
    root: NonNull<sys::lv_obj_t>,
    revision: u32,
    _thread: PhantomData<*mut ()>,
}

impl<const N: usize> NativeTree<N> {
    /// # Safety
    /// `root` must remain a live LVGL object until this tree is dropped. Create,
    /// read, mutate and drop this adapter on the LVGL thread. No LVGL mutation,
    /// deinitialization or callback reentry may overlap a read_node call.
    pub unsafe fn new(root: NonNull<sys::lv_obj_t>) -> Self {
        Self {
            root,
            revision: 1,
            _thread: PhantomData,
        }
    }
    /// Invalidate client cursors after the application changes its native tree.
    /// A session must be replaced if the revision space is exhausted.
    pub fn changed(&mut self) -> Result<(), Status> {
        self.revision = self.revision.checked_add(1).ok_or(Status::Capacity)?;
        Ok(())
    }

    /// Retain a bounded snapshot of node values between reads of the same
    /// revision. This trades inline storage for one traversal per revision.
    /// Call `changed()` before the next read after any relevant LVGL mutation.
    pub fn with_snapshot(self) -> SnapshotTree<N> {
        SnapshotTree {
            tree: self,
            nodes: [NativeNode::default(); N],
            count: 0,
        }
    }

    // Scan the whole tree even for a single cursor so a capacity error
    // never exposes a valid-looking prefix. Only the local queue holds pointers.
    fn collect(&self, start: usize, output: &mut [NativeNode]) -> Result<usize, Status> {
        if N == 0 {
            return Err(Status::Capacity);
        }
        let mut objects = [core::ptr::null_mut(); N];
        objects[0] = self.root.as_ptr();
        let mut count = 1;
        let mut index = 0;
        // SAFETY: the constructor guarantees live objects and exclusive UI
        // access for the entire walk, including the reads at discovery time.
        unsafe {
            if start == 0 {
                output[0] = NativeNode::read(objects[0], 0);
            }
            while index < count {
                let children = sys::lv_obj_get_child_count(objects[index]);
                for child_index in 0..children {
                    if count == N {
                        return Err(Status::Capacity);
                    }
                    let child_index = i32::try_from(child_index).map_err(|_| Status::Capacity)?;
                    let child = sys::lv_obj_get_child(objects[index], child_index);
                    if child.is_null() {
                        return Err(Status::Stale);
                    }
                    objects[count] = child;
                    if count >= start {
                        if let Some(slot) = output.get_mut(count - start) {
                            *slot = NativeNode::read(child, index as u32 + 1);
                        }
                    }
                    count += 1;
                }
                index += 1;
            }
        }
        Ok(count)
    }
}

#[derive(Clone, Copy, Default)]
struct NativeNode {
    kind: &'static str,
    parent: u32,
    bounds: [i32; 4],
    flags: u32,
}

impl NativeNode {
    // SAFETY: object is live on the exclusively held LVGL thread.
    unsafe fn read(object: *mut sys::lv_obj_t, parent: u32) -> Self {
        unsafe {
            let mut area = core::mem::zeroed::<sys::lv_area_t>();
            sys::lv_obj_get_coords(object, &mut area);
            Self {
                kind: object_kind(object),
                parent,
                bounds: [area.x1, area.y1, area.x2, area.y2],
                flags: sys::lv_obj_get_state(object),
            }
        }
    }

    fn node(self, cursor: u32, count: usize, revision: u32) -> Result<UiNode<'static>, Status> {
        let [x, y, x2, y2] = self.bounds;
        let id = cursor.checked_add(1).ok_or(Status::Capacity)?;
        Ok(UiNode {
            id,
            parent: self.parent,
            kind: self.kind,
            name: "",
            x,
            y,
            width: u32::try_from((x2 as i64 - x as i64 + 1).max(0))
                .map_err(|_| Status::Internal)?,
            height: u32::try_from((y2 as i64 - y as i64 + 1).max(0))
                .map_err(|_| Status::Internal)?,
            flags: self.flags,
            revision,
            next_cursor: ((id as usize) < count).then_some(id),
        })
    }
}

impl<const N: usize> TreeSource for NativeTree<N> {
    fn revision(&self) -> u32 {
        self.revision
    }
    fn read_node(&mut self, cursor: u32) -> Result<UiNode<'_>, Status> {
        let mut output = [NativeNode::default()];
        let count = self.collect(cursor as usize, &mut output)?;
        if cursor as usize >= count {
            return Err(Status::InvalidArgument);
        }
        output[0].node(cursor, count, self.revision)
    }
}

/// Opt-in value cache created by [`NativeTree::with_snapshot`]. It stores no
/// child pointers. The wrapped tree's root lifetime and thread rules still apply.
pub struct SnapshotTree<const N: usize> {
    tree: NativeTree<N>,
    nodes: [NativeNode; N],
    count: usize,
}

impl<const N: usize> SnapshotTree<N> {
    /// Invalidate all cached values, including geometry and widget state.
    pub fn changed(&mut self) -> Result<(), Status> {
        self.count = 0;
        self.tree.changed()
    }
}

impl<const N: usize> TreeSource for SnapshotTree<N> {
    fn revision(&self) -> u32 {
        self.tree.revision()
    }
    fn read_node(&mut self, cursor: u32) -> Result<UiNode<'_>, Status> {
        if self.count == 0 {
            self.count = self.tree.collect(0, &mut self.nodes)?;
        }
        self.nodes[..self.count]
            .get(cursor as usize)
            .ok_or(Status::InvalidArgument)?
            .node(cursor, self.count, self.revision())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UiBridge;
    use escope_protocol::{decode_payload, encode_payload, TreeQuery};

    #[test]
    fn reports_native_widgets_and_layouts_without_changing_identity() {
        // SAFETY: exclusive, synchronous LVGL access; the adapter is dropped
        // before display deletion and deinitialization.
        unsafe {
            sys::lv_init();
            let display = NonNull::new(sys::lv_display_create(64, 64)).unwrap();
            let screen = NonNull::new(sys::lv_screen_active()).unwrap();
            let column = sys::lv_obj_create(screen.as_ptr());
            sys::lv_obj_set_flex_flow(column, sys::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN_WRAP_REVERSE);
            let row = sys::lv_obj_create(screen.as_ptr());
            sys::lv_obj_set_flex_flow(row, sys::lv_flex_flow_t_LV_FLEX_FLOW_ROW_REVERSE);
            let grid = sys::lv_obj_create(screen.as_ptr());
            sys::lv_obj_set_style_layout(grid, sys::lv_layout_t_LV_LAYOUT_GRID as u16, 0);
            let button = sys::lv_button_create(column);
            // A widget can itself have a layout. Its class must take priority.
            sys::lv_obj_set_flex_flow(button, sys::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            sys::lv_label_create(button);
            sys::lv_obj_update_layout(screen.as_ptr());
            {
                let mut tree = NativeTree::<16>::new(screen);
                for (cursor, kind, parent) in [
                    (0, "lv_obj", 0),
                    (1, "column", 1),
                    (2, "row", 1),
                    (3, "grid", 1),
                    (4, "button", 2),
                    (5, "label", 5),
                ] {
                    let node = tree.read_node(cursor).unwrap();
                    assert_eq!(node.kind, kind, "cursor {cursor}");
                    assert_eq!(
                        (node.id, node.parent, node.revision),
                        (cursor + 1, parent, 1)
                    );
                    assert!(
                        node.name.is_empty(),
                        "semantic names remain application-owned"
                    );
                }
            }
            sys::lv_display_delete(display.as_ptr());
            sys::lv_deinit();
        }
    }

    #[test]
    fn snapshot_matches_bfs_and_rebuilds_after_deletion_and_capacity_errors() {
        // SAFETY: exclusive access on one thread, adapters drop before the display.
        unsafe {
            sys::lv_init();
            let display = NonNull::new(sys::lv_display_create(80, 80)).unwrap();
            let root = NonNull::new(sys::lv_screen_active()).unwrap();
            let left = sys::lv_obj_create(root.as_ptr());
            let right = sys::lv_obj_create(root.as_ptr());
            let label = sys::lv_label_create(left);
            sys::lv_obj_update_layout(root.as_ptr());
            {
                let mut zero = NativeTree::<0>::new(root).with_snapshot();
                assert_eq!(zero.read_node(0), Err(Status::Capacity));
                let mut direct = NativeTree::<4>::new(root);
                let mut cached = NativeTree::<4>::new(root).with_snapshot();
                for i in [3, 0, 2, 1, 4, u32::MAX] {
                    assert_eq!(direct.read_node(i), cached.read_node(i));
                }
                assert_eq!(cached.read_node(3).unwrap().parent, 2);
                assert_eq!(cached.count, 4);
                sys::lv_obj_delete(label);
                sys::lv_obj_set_size(right, 13, 14);
                sys::lv_obj_update_layout(root.as_ptr());
                cached.changed().unwrap();
                direct.changed().unwrap();
                assert_eq!(cached.count, 0);
                assert_eq!(cached.read_node(3), Err(Status::InvalidArgument));
                let last = cached.read_node(2).unwrap();
                assert_eq!(
                    (last.revision, last.width, last.height, last.next_cursor),
                    (2, 13, 14, None)
                );
                assert_eq!(last, direct.read_node(2).unwrap());

                let extra = sys::lv_obj_create(right);
                sys::lv_obj_create(extra);
                cached.changed().unwrap();
                for i in [0, 1, 4] {
                    assert_eq!(cached.read_node(i), Err(Status::Capacity));
                    assert_eq!(cached.count, 0);
                }
                sys::lv_obj_delete(extra);
                cached.changed().unwrap();
                assert_eq!(cached.read_node(0).unwrap().revision, 4);
            }
            sys::lv_display_delete(display.as_ptr());
            sys::lv_deinit();
        }
    }

    #[test]
    fn reads_real_native_tree_and_rejects_old_revision() {
        // SAFETY: this test has exclusive LVGL access and tears down the
        // adapter before display deletion/deinitialization.
        unsafe {
            sys::lv_init();
            let display = NonNull::new(sys::lv_display_create(64, 64)).unwrap();
            let screen = NonNull::new(sys::lv_screen_active()).unwrap();
            let child = sys::lv_obj_create(screen.as_ptr());
            sys::lv_obj_set_pos(child, 3, 4);
            sys::lv_obj_set_size(child, 20, 18);
            sys::lv_obj_update_layout(screen.as_ptr());
            {
                let tree = NativeTree::<16>::new(screen);
                let mut bridge = UiBridge::new(tree);
                let mut request = [0; 64];
                let mut reply = [0; 1024];
                let n = encode_payload(
                    &TreeQuery {
                        cursor: 1,
                        revision: 1,
                    },
                    &mut request,
                )
                .unwrap();
                let size = bridge.tree(&request[..n], &mut reply).unwrap();
                let node: UiNode<'_> = decode_payload(&reply[..size]).unwrap();
                assert_eq!((node.parent, node.width, node.height), (1, 20, 18));
                sys::lv_obj_delete(child);
                bridge.source_mut().changed().unwrap();
                assert_eq!(bridge.tree(&request[..n], &mut reply), Err(Status::Stale));
            }
            sys::lv_display_delete(display.as_ptr());
            sys::lv_deinit();
        }
    }
}
