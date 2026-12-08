// SPDX-License-Identifier: GPL-2.0-or-later
//! What the overlay does with pointer and key input (port of native/capture/overlay.cpp, without the
//! widgets). The overlay is shown 1:1, so view coordinates are native pixels of the frozen image.
use crate::render::{mark_bounds, paint, paint_order, Color, EffectCache, Image, Mark, Point, Rect, Style, Tool};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowBounds {
    pub client: Rect,
    pub frame: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    F2,
    Delete,
    Enter,
    Escape,
    Char(char),
}

#[derive(Clone, Copy, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Nothing for the caller to do beyond repainting.
    Handled,
    /// Finish with the current image.
    Accept,
    /// Cancel the capture.
    Reject,
    /// Ask for the label of this new Text mark, then call `add_label`.
    NewLabel(Mark),
    /// Ask for a new label for the active Text or Number mark, then call `replace_label`.
    EditLabel(Mark),
}

pub struct Editor {
    pub frozen: Image,
    pub windows: Vec<WindowBounds>,
    pub selection: Rect,
    pub tool: Tool,
    pub color: Color,
    pub width: i64,
    pub borders: bool,
    pub marks: Vec<Mark>,
    pub active: Option<usize>,
    pub lens: Option<Point>,
    pub style: Style,
    previous: Rect,
    origin: Point,
    pointer: Point,
    past: Vec<Vec<Mark>>,
    future: Vec<Vec<Mark>>,
    dragging: bool,
    moving: bool,
    /// Edges being resized: left, right, top, bottom.
    edges: [bool; 4],
    rendered: Option<Image>,
    cache: EffectCache,
}

impl Editor {
    pub fn new(frozen: Image, windows: Vec<WindowBounds>) -> Self {
        Self {
            frozen,
            windows,
            selection: Rect::default(),
            tool: Tool::Select,
            color: [0xe8, 0x37, 0x59, 255],
            width: 3,
            borders: true,
            marks: Vec::new(),
            active: None,
            lens: None,
            style: Style::default(),
            previous: Rect::default(),
            origin: (0, 0),
            pointer: (-1, -1),
            past: Vec::new(),
            future: Vec::new(),
            dragging: false,
            moving: false,
            edges: [false; 4],
            rendered: None,
            cache: EffectCache::new(),
        }
    }

    fn view(&self) -> Point {
        (self.frozen.width as i64, self.frozen.height as i64)
    }

    pub fn choose_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.active = None;
    }

    fn checkpoint(&mut self) {
        self.rendered = None;
        self.past.push(self.marks.clone());
        self.future.clear();
    }

    pub fn undo(&mut self) {
        if let Some(marks) = self.past.pop() {
            self.future.push(std::mem::replace(&mut self.marks, marks));
            self.rendered = None;
            self.active = None;
        }
    }

    pub fn redo(&mut self) {
        if let Some(marks) = self.future.pop() {
            self.past.push(std::mem::replace(&mut self.marks, marks));
            self.rendered = None;
            self.active = None;
        }
    }

    fn hit_window(&self, at: Point) -> Rect {
        self.windows
            .iter()
            .map(|w| if self.borders { w.frame } else { w.client })
            .find(|area| area.contains(at))
            .map(|area| area.intersected(self.frozen.rect()))
            .unwrap_or_default()
    }

    /// The frozen image with every mark applied. Re-rendered only after the marks changed.
    pub fn annotated(&mut self) -> &Image {
        if self.rendered.is_none() {
            let mut image = self.frozen.clone();
            paint(&mut image, &self.frozen, self.view(), &self.marks, &self.style, Some(&mut self.cache));
            self.rendered = Some(image);
        }
        self.rendered.as_ref().unwrap()
    }

    /// True until the next `annotated` call if the picture on screen is stale.
    pub fn stale(&self) -> bool {
        self.rendered.is_none()
    }

    /// What Copy, Save and ScreenGrab receive: the annotated image cut to the selection.
    pub fn result(&mut self) -> Image {
        let selection = self.selection;
        let image = self.annotated();
        if selection.is_empty() {
            image.clone()
        } else {
            image.copy(selection)
        }
    }

    /// The region shown undimmed: the window under the pointer in Window mode, else the selection.
    pub fn highlight(&self) -> Rect {
        if self.tool == Tool::Window {
            self.hit_window(self.pointer)
        } else {
            self.selection
        }
    }

    /// Where to draw the magnifier and its 11 x 11 patch (black outside the image). `monitors` are in
    /// overlay coordinates; the lens stays on the pointer's monitor and off the toolbar.
    pub fn lens_view(&mut self, monitors: &[Rect], bar: Rect) -> Option<(Rect, Image)> {
        let at = self.lens.filter(|_| self.tool == Tool::Select)?;
        let area = monitors.iter().find(|m| m.contains(at))?;
        let target = [12, -89]
            .into_iter()
            .flat_map(|dy| [12, -89].map(|dx| Rect::new(at.0 + dx, at.1 + dy, 77, 77)))
            .find(|target| area.intersected(*target) == *target && !bar.intersects(*target))?;
        let image = self.annotated();
        let mut patch = Image::new(11, 11, [0, 0, 0, 255]);
        for y in 0..11 {
            for x in 0..11 {
                let from = (at.0 - 5 + x, at.1 - 5 + y);
                if image.rect().contains(from) {
                    patch.set_pixel(x, y, image.pixel(from.0, from.1));
                }
            }
        }
        Some((target, patch))
    }

    pub fn press(&mut self, at: Point) -> Outcome {
        self.origin = at;
        if self.tool == Tool::Window {
            let window = self.hit_window(at);
            if window.is_empty() {
                return Outcome::Handled;
            }
            self.selection = window;
            return Outcome::Accept;
        }
        self.dragging = true;
        match self.tool {
            Tool::Select => {
                let s = self.selection;
                self.previous = s;
                self.moving = s.contains(at);
                self.edges = [false; 4];
                if !s.is_empty() && s.adjusted(-5, -5, 5, 5).contains(at) {
                    if (at.0 - s.x).abs() <= 5 {
                        self.edges[0] = true;
                    } else if (at.0 - s.right()).abs() <= 5 {
                        self.edges[1] = true;
                    }
                    if (at.1 - s.y).abs() <= 5 {
                        self.edges[2] = true;
                    } else if (at.1 - s.bottom()).abs() <= 5 {
                        self.edges[3] = true;
                    }
                }
                if !self.moving && self.edges == [false; 4] {
                    self.selection = Rect::span(at, at);
                }
            }
            Tool::EditMarks => {
                self.active = None;
                for index in paint_order(&self.marks).into_iter().rev() {
                    if mark_bounds(&self.marks[index], self.view(), &self.style).adjusted(-5, -5, 5, 5).contains(at) {
                        self.checkpoint();
                        self.active = Some(index);
                        break;
                    }
                }
            }
            tool => {
                let mut mark = Mark { tool, points: vec![at, at], text: String::new(), color: self.color, width: self.width, font: None };
                if tool == Tool::Highlight {
                    mark.color = [255, 255, 0, 115];
                    mark.width = mark.width.max(15);
                }
                if tool == Tool::Text {
                    self.dragging = false;
                    return Outcome::NewLabel(mark);
                }
                if tool == Tool::Number {
                    mark.text = (1 + self.marks.iter().filter(|m| m.tool == Tool::Number).count()).to_string();
                }
                self.add_label(mark);
            }
        }
        Outcome::Handled
    }

    /// Add a finished mark as one undo step and make it the active one.
    pub fn add_label(&mut self, mark: Mark) {
        self.checkpoint();
        self.marks.push(mark);
        self.active = Some(self.marks.len() - 1);
    }

    /// Replace the active mark with an edited copy; no undo step if nothing changed.
    pub fn replace_label(&mut self, mark: Mark) {
        if let Some(index) = self.active.filter(|&i| i < self.marks.len() && self.marks[i] != mark) {
            self.checkpoint();
            self.marks[index] = mark;
        }
    }

    pub fn motion(&mut self, at: Point, shift: bool) {
        let at = (at.0.clamp(0, self.frozen.width as i64 - 1), at.1.clamp(0, self.frozen.height as i64 - 1));
        self.lens = shift.then_some(at);
        self.pointer = at;
        if !self.dragging {
            return;
        }
        let (width, height) = self.view();
        if self.tool == Tool::Select {
            let p = self.previous;
            if self.edges != [false; 4] {
                let (mut left, mut right, mut top, mut bottom) = (p.x, p.right(), p.y, p.bottom());
                if self.edges[0] {
                    left = at.0.min(p.right());
                }
                if self.edges[1] {
                    right = at.0.max(p.x);
                }
                if self.edges[2] {
                    top = at.1.min(p.bottom());
                }
                if self.edges[3] {
                    bottom = at.1.max(p.y);
                }
                self.selection = Rect::span((left, top), (right, bottom));
            } else if self.moving {
                let (x, y) = (p.x + at.0 - self.origin.0, p.y + at.1 - self.origin.1);
                self.selection = Rect::new(x.min(width - p.w).max(0), y.min(height - p.h).max(0), p.w, p.h);
            } else {
                self.selection = Rect::span(self.origin, at);
            }
        } else if let Some(mark) = self.active.and_then(|i| self.marks.get_mut(i)) {
            self.rendered = None;
            if self.tool == Tool::EditMarks {
                let by = (at.0 - self.origin.0, at.1 - self.origin.1);
                for point in &mut mark.points {
                    *point = (point.0 + by.0, point.1 + by.1);
                }
                self.origin = at;
            } else if matches!(mark.tool, Tool::Pen | Tool::Highlight) {
                mark.points.push(at);
            } else {
                let first = mark.points[0];
                let mut end = at;
                if shift && matches!(mark.tool, Tool::Line | Tool::Arrow) {
                    // Snap to the nearest multiple of 45 degrees, keeping the length.
                    let (dx, dy) = ((at.0 - first.0) as f64, (at.1 - first.1) as f64);
                    let step = std::f64::consts::FRAC_PI_4;
                    let (angle, length) = ((dy.atan2(dx) / step).round() * step, dx.hypot(dy));
                    end = (first.0 + (length * angle.cos()).round() as i64, first.1 + (length * angle.sin()).round() as i64);
                }
                *mark.points.last_mut().unwrap() = end;
            }
        }
    }

    pub fn release(&mut self, at: Point, shift: bool) {
        if self.dragging {
            self.motion(at, shift);
            self.dragging = false;
        }
    }

    pub fn key(&mut self, key: Key, mods: Modifiers) -> Outcome {
        let fine = mods.shift;
        let resize = mods.alt || (fine && mods.control);
        let (width, height) = self.view();
        if !self.dragging && self.tool == Tool::Select && !self.selection.is_empty() {
            let step = if fine { 1 } else { 15 };
            let delta = match key {
                Key::Left => (-step, 0),
                Key::Right => (step, 0),
                Key::Up => (0, -step),
                Key::Down => (0, step),
                _ => (0, 0),
            };
            if delta != (0, 0) {
                let s = self.selection;
                if resize {
                    let right = (s.right() + delta.0).min(width - 1).max(s.x);
                    let bottom = (s.bottom() + delta.1).min(height - 1).max(s.y);
                    self.selection = Rect::span((s.x, s.y), (right, bottom));
                } else {
                    self.selection = Rect::new((s.x + delta.0).min(width - s.w).max(0), (s.y + delta.1).min(height - s.h).max(0), s.w, s.h);
                }
                if fine {
                    let s = self.selection;
                    self.lens = Some(if resize { (s.right(), s.bottom()) } else { ((s.x + s.right()) / 2, (s.y + s.bottom()) / 2) });
                }
                return Outcome::Handled;
            }
        }
        let active = self.active.filter(|&i| i < self.marks.len());
        match key {
            Key::F2 if self.tool == Tool::EditMarks && active.is_some() => {
                let mark = &self.marks[active.unwrap()];
                if matches!(mark.tool, Tool::Text | Tool::Number) {
                    return Outcome::EditLabel(mark.clone());
                }
            }
            Key::Char('c') if mods.control => return Outcome::Accept,
            Key::Char('z') if mods.control && !mods.shift => self.undo(),
            Key::Char('z') | Key::Char('y') if mods.control => self.redo(),
            Key::Delete if active.is_some() => {
                self.checkpoint();
                self.marks.remove(active.unwrap());
                self.active = None;
            }
            Key::Enter => return Outcome::Accept,
            Key::Char('w') => self.choose_tool(Tool::Window),
            Key::Char('b') => self.borders = !self.borders,
            Key::Escape => return Outcome::Reject,
            _ => {}
        }
        Outcome::Handled
    }

    /// Shift released: the magnifier goes away.
    pub fn shift_released(&mut self) {
        self.lens = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const WHITE: Color = [255, 255, 255, 255];
    const BLACK: Color = [0, 0, 0, 255];
    const NONE: Modifiers = Modifiers { shift: false, control: false, alt: false };
    const SHIFT: Modifiers = Modifiers { shift: true, control: false, alt: false };

    fn editor() -> Editor {
        Editor::new(Image::new(640, 480, WHITE), Vec::new())
    }
    fn drag(e: &mut Editor, from: Point, to: Point) {
        e.press(from);
        e.motion(to, false);
        e.release(to, false);
    }

    // native/capture/overlay_test.cpp
    #[test]
    fn redact_undo_redo() {
        let mut e = editor();
        e.choose_tool(Tool::Redact);
        let before = e.result();
        drag(&mut e, (100, 150), (190, 200));
        let after = e.result();
        assert!(after.pixel(150, 175) == BLACK && before.pixel(150, 175) == WHITE);
        assert!(!e.stale(), "the rendered image is kept between exports");
        let control = Modifiers { control: true, ..NONE };
        e.key(Key::Char('z'), control);
        assert!(e.result() == before);
        e.key(Key::Char('z'), Modifiers { shift: true, ..control });
        assert!(e.result() == after);
    }

    #[test]
    fn selection_drag_move_resize_and_keys() {
        let mut e = editor();
        assert_eq!(e.key(Key::Enter, NONE), Outcome::Accept);
        assert_eq!((e.result().width, e.result().height), (640, 480), "Enter with no region keeps the full frame");
        drag(&mut e, (299, 355), (125, 200));
        assert_eq!(e.selection, Rect::span((125, 200), (299, 355)));
        drag(&mut e, (200, 300), (210, 290)); // inside: move
        assert_eq!(e.selection, Rect::new(135, 190, 175, 156));
        drag(&mut e, (200, 300), (-500, -500)); // stays on the image
        assert_eq!(e.selection, Rect::new(0, 0, 175, 156));
        drag(&mut e, (176, 80), (300, 80)); // right edge
        assert_eq!(e.selection, Rect::new(0, 0, 301, 156));
        drag(&mut e, (2, 157), (50, 100)); // bottom-left corner
        assert_eq!(e.selection, Rect::span((50, 0), (300, 100)));
        e.key(Key::Right, NONE);
        e.key(Key::Down, SHIFT);
        assert_eq!(e.selection, Rect::new(65, 1, 251, 101));
        assert_eq!(e.lens, Some((190, 51)), "fine steps show the lens at the centre");
        e.key(Key::Left, Modifiers { alt: true, ..NONE });
        e.key(Key::Down, Modifiers { shift: true, control: true, alt: false });
        assert_eq!(e.selection, Rect::new(65, 1, 236, 102));
        for _ in 0..80 {
            e.key(Key::Left, Modifiers { alt: true, ..NONE });
            e.key(Key::Right, NONE);
        }
        assert_eq!(e.selection, Rect::new(639, 1, 1, 102), "one pixel minimum, kept inside the image");
        assert_eq!((e.result().width, e.result().height), (1, 102));
        assert_eq!(e.key(Key::Escape, NONE), Outcome::Reject);
    }

    #[test]
    fn windows_marks_and_lens() {
        let window = WindowBounds { client: Rect::new(600, 100, 100, 100), frame: Rect::new(595, 80, 110, 125) };
        let mut e = Editor::new(Image::new(640, 480, WHITE), vec![window]);
        assert_eq!(e.key(Key::Char('w'), NONE), Outcome::Handled);
        assert_eq!(e.tool, Tool::Window);
        e.motion((598, 90), false);
        assert_eq!(e.highlight(), Rect::new(595, 80, 45, 125), "frame, clipped to the capture");
        e.key(Key::Char('b'), NONE);
        assert!(e.highlight().is_empty(), "titlebar is outside the client area");
        assert_eq!(e.press((10, 10)), Outcome::Handled);
        assert_eq!(e.press((610, 110)), Outcome::Accept);
        assert_eq!(e.selection, Rect::new(600, 100, 40, 100));

        let mut e = editor();
        e.choose_tool(Tool::Number);
        e.press((50, 50));
        e.release((50, 50), false);
        e.press((90, 50));
        e.release((90, 50), false);
        assert_eq!(e.marks.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        e.choose_tool(Tool::Line);
        e.press((100, 100));
        e.motion((200, 110), true);
        e.release((200, 110), true);
        assert_eq!(e.marks[2].points, [(100, 100), (200, 100)], "Shift snaps a line to 45 degree steps");
        e.choose_tool(Tool::Text);
        let Outcome::NewLabel(mut label) = e.press((300, 300)) else { panic!("text asks for its label") };
        assert_eq!(e.marks.len(), 3, "nothing is added until the label is confirmed");
        label.text = "Doro".into();
        e.add_label(label);
        e.choose_tool(Tool::EditMarks);
        drag(&mut e, (150, 100), (150, 130)); // the line
        assert_eq!(e.marks[2].points, [(100, 130), (200, 130)]);
        assert_eq!(e.key(Key::F2, NONE), Outcome::Handled, "a line has no label");
        e.press((50, 50));
        e.release((50, 50), false);
        let Outcome::EditLabel(mut stamp) = e.key(Key::F2, NONE) else { panic!("F2 edits a stamp") };
        stamp.text = "9".into();
        e.replace_label(stamp);
        assert_eq!(e.marks[0].text, "9");
        e.key(Key::Delete, NONE);
        assert_eq!(e.marks.len(), 3);
        e.undo();
        e.undo();
        assert_eq!(e.marks[0].text, "1");

        e.choose_tool(Tool::Select);
        let monitors = [Rect::new(0, 0, 640, 480)];
        e.motion((600, 20), true);
        let (target, patch) = e.lens_view(&monitors, Rect::new(200, 8, 240, 60)).unwrap();
        assert_eq!(target, Rect::new(511, 32, 77, 77), "the lens moves to the side that fits");
        assert_eq!(patch.pixel(5, 5), WHITE);
        e.motion((639, 479), true);
        assert_eq!(e.lens_view(&monitors, Rect::default()).unwrap().1.pixel(10, 10), BLACK, "outside the image is black");
        e.shift_released();
        assert!(e.lens_view(&monitors, Rect::default()).is_none());
    }
}
