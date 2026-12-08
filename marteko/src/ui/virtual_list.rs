//! A list that only builds the rows you can see.
//!
//! With 100,000 rows of 40 pixels and a 600 pixel high window, about 30 rows
//! exist at any time. Scrolling reuses the rows that stay visible and builds
//! only the ones that come into view.

use std::rc::Rc;

use crate::reactive::{memo, signal};
use crate::view::{IntoView, View, div, each, reactive};

/// A scrollable list with rows of a fixed height.
///
/// ```
/// use marteko::prelude::*;
/// use marteko::ui::*;
///
/// let list = VirtualList::new(|| 100_000, 40.0, |i| div().text(format!("Row {i}")))
///     .height(480.0);
/// ```
pub struct VirtualList {
    count: Rc<dyn Fn() -> usize>,
    row_height: f64,
    height: f64,
    overscan: usize,
    row: Rc<dyn Fn(usize) -> View>,
}

impl VirtualList {
    /// `count` is reactive. `row` builds the row at an index.
    pub fn new<V: IntoView>(
        count: impl Fn() -> usize + 'static,
        row_height: f64,
        row: impl Fn(usize) -> V + 'static,
    ) -> Self {
        VirtualList {
            count: Rc::new(count),
            row_height,
            height: 400.0,
            overscan: 4,
            row: Rc::new(move |i| row(i).into_view()),
        }
    }

    /// The height of the visible window in pixels.
    pub fn height(mut self, pixels: f64) -> Self {
        self.height = pixels;
        self
    }

    /// Extra rows built above and below the window, so fast scrolling does
    /// not show gaps.
    pub fn overscan(mut self, rows: usize) -> Self {
        self.overscan = rows;
        self
    }
}

impl IntoView for VirtualList {
    fn into_view(self) -> View {
        let rh = self.row_height;
        let overscan = self.overscan;
        let scroll_top = signal(0.0_f64);
        let viewport = signal(self.height);
        let count = self.count;
        let count_for_range = Rc::clone(&count);

        // Which rows are visible. A memo: scrolling within the same row
        // range changes nothing downstream.
        let range = memo(move || {
            let total = count_for_range();
            let first = (scroll_top.get() / rh).floor() as usize;
            let visible = (viewport.get() / rh).ceil() as usize + 1;
            let start = first.saturating_sub(overscan).min(total);
            let end = (first + visible + overscan).min(total);
            (start, end)
        });

        let row = self.row;
        div()
            .class("mk-virtual")
            .style("height", format!("{}px", self.height))
            .attr("tabindex", "0")
            .on("scroll", move |e| {
                scroll_top.set_if_changed(e.scroll_top);
                viewport.set_if_changed(e.client_height);
            })
            .child(
                div()
                    .class("mk-virtual-spacer")
                    .style(
                        "height",
                        reactive(move || format!("{}px", count() as f64 * rh)),
                    )
                    .child(each(
                        move || {
                            let (start, end) = range.get();
                            (start..end).collect::<Vec<usize>>()
                        },
                        |i| *i,
                        move |i| {
                            div()
                                .class("mk-virtual-row")
                                .style("height", format!("{rh}px"))
                                .style("transform", format!("translateY({}px)", i as f64 * rh))
                                .child(row(i))
                        },
                    )),
            )
            .into_view()
    }
}
