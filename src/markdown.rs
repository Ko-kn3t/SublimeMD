//! Renders Markdown to native styled text. No HTML, no web view: nothing in a document
//! can run code, and showing one never reaches the network.

use std::path::{Component, Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;
use crate::file;
use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, HeadingLevel, LinkType, MetadataBlockKind, Options, Parser, Tag, TagEnd,
};

const BODY: f64 = 14.0;
const INDENT: f64 = 24.0;
const LINE_BREAK: &str = "\u{2028}";
/// Quotes and lists nested deeper than this are drawn at this depth. Every line keeps a
/// list of the blocks around it, so without a limit memory use is quadratic.
const MAX_DEPTH: usize = 20;
const MAX_IMAGE: u64 = 64 << 20;
// Limits on what is previewed. See `safe_options`.
const MAX_PREVIEW: usize = 5 << 20;
const MAX_CELLS: usize = 100_000;
const MAX_STEPS: usize = 1_000_000_000;

enum Container {
    Block(Retained<NSTextBlock>),
    /// `Some(n)` is an ordered list whose next number is `n`.
    List(Option<u64>),
}

#[derive(Clone, Copy, PartialEq)]
enum Para {
    Body,
    Heading(usize),
    Code,
    Cell(NSTextAlignment),
    Rule,
    Gap,
}

struct Table {
    table: Retained<NSTextTable>,
    aligns: Vec<Alignment>,
    row: isize,
    col: isize,
}

struct Renderer<'a> {
    out: Retained<NSTextStorage>,
    base: Option<&'a Path>,
    folders: &'a [PathBuf],
    width: f64,
    stack: Vec<Container>,
    /// Open quotes and lists beyond `MAX_DEPTH`, which are not on the stack.
    too_deep: usize,
    para: Para,
    loose: bool,
    /// Bullet or number waiting for the first text of its item.
    marker: Option<String>,
    /// Style of the line being written, if one is open.
    line: Option<Retained<NSParagraphStyle>>,
    line_start: usize,
    table: Option<Table>,
    bold: usize,
    italic: usize,
    strike: usize,
    mono: bool,
    dim: bool,
    quotes: usize,
    links: Vec<String>,
    /// Destination and alt text of the image being read.
    image: Option<(String, String)>,
    /// Text of the code or HTML block being read.
    raw: Option<String>,
}

/// `base` is the folder relative image paths start from. Images load only from there and
/// from `folders`. `width` limits their size.
pub fn render(src: &str, base: Option<&Path>, folders: &[PathBuf], width: f64) -> Retained<NSTextStorage> {
    let mut r = Renderer {
        out: NSTextStorage::new(),
        base,
        folders,
        width,
        stack: Vec::new(),
        too_deep: 0,
        para: Para::Body,
        loose: true,
        marker: None,
        line: None,
        line_start: 0,
        table: None,
        bold: 0,
        italic: 0,
        strike: 0,
        mono: false,
        dim: false,
        quotes: 0,
        links: Vec::new(),
        image: None,
        raw: None,
    };
    r.out.beginEditing();
    if let Some(options) = safe_options(src) {
        let (yaml, body) = front_matter(src);
        if let Some(yaml) = yaml {
            r.start(Tag::MetadataBlock(MetadataBlockKind::YamlStyle));
            r.push(yaml);
            r.end(TagEnd::MetadataBlock(MetadataBlockKind::YamlStyle));
        }
        for event in Parser::new_ext(body, options) {
            r.event(event);
        }
    } else {
        r.dim = true;
        r.push("This document is too large or complex to preview.");
    }
    r.end_line();
    r.out.endEditing();
    r.out
}

/// Parser options for a document, or `None` if it could freeze the app.
///
/// For some input the parser needs time or memory far beyond the document's size, and it
/// can't be interrupted. This estimates the worst case first, in one pass over the lines:
/// - Short table rows are filled up to the width of the table, so 20 KB can become over
///   a million cells. Beyond `MAX_CELLS`, tables are shown as plain text.
/// - A link title is read again from its start for each of its lines.
/// - Each line is compared with every quote and list that is open.
fn safe_options(src: &str) -> Option<Options> {
    if src.len() > MAX_PREVIEW {
        return None;
    }
    let (mut lines, mut depth, mut steps) = (0, 0, 0);
    let (mut paragraph, mut columns, mut cells) = (0, 0, 0);
    // The parser also ends lines at a lone CR.
    for line in src.split('\n').flat_map(|l| l.strip_suffix('\r').unwrap_or(l).split('\r')) {
        lines += 1;
        if line.trim_matches([' ', '\t']).is_empty() {
            (paragraph, columns) = (0, 0);
            continue;
        }
        // Adds up to the square of the number of lines.
        paragraph += 1;
        steps += 2 * paragraph;
        // At most this many quotes and lists can start on the line.
        let markers = line.bytes().take_while(|b| b" \t>+*-.)0123456789".contains(b)).count();
        depth = depth.max(markers);
        let pipes = line.bytes().filter(|&b| b == b'|').count();
        // The row under a table's heading, which sets the number of columns.
        if pipes > 0 && line.bytes().all(|b| b"|:- \t>+*.)0123456789".contains(&b)) {
            columns = columns.max(pipes + 1);
        }
        if columns > 0 {
            cells += columns.max(pipes);
        }
    }
    if steps + 3 * depth * lines > MAX_STEPS {
        return None;
    }
    let mut options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    options.set(Options::ENABLE_TABLES, cells <= MAX_CELLS);
    Some(options)
}

/// Splits off YAML between `---` lines at the start. The parser's own support looks for it
/// throughout the document, reading to the end each time it finds no closing line.
fn front_matter(src: &str) -> (Option<&str>, &str) {
    let mut lines = src.split_inclusive('\n');
    let start = lines.next().filter(|l| l.trim_end() == "---").map_or(0, str::len);
    let mut end = start;
    for line in lines.take_while(|_| start > 0) {
        if matches!(line.trim_end(), "---" | "...") && end > start {
            return (Some(&src[start..end]), &src[end + line.len()..]);
        }
        if end == start && line.trim().is_empty() {
            break;
        }
        end += line.len();
    }
    (None, src)
}

impl Renderer<'_> {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.push(&t),
            Event::Code(t) => {
                self.mono = true;
                self.push(&t);
                self.mono = false;
            }
            Event::SoftBreak => self.push(" "),
            Event::HardBreak => self.push(LINE_BREAK),
            Event::Rule => {
                self.break_block();
                self.stack.push(Container::Block(self.rule_block()));
                self.para = Para::Rule;
                self.begin_line();
                self.end_line();
                self.para = Para::Body;
                self.stack.pop();
            }
            Event::TaskListMarker(done) => self.marker = Some(if done { "☑" } else { "☐" }.into()),
            Event::Html(t) => self.push(&t),
            Event::InlineHtml(t) => {
                let tag: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                if matches!(tag.to_ascii_lowercase().as_str(), "<br>" | "<br/>") {
                    self.push(LINE_BREAK);
                } else if !tag.starts_with("<!--") {
                    self.dim = true;
                    self.push(&t);
                    self.dim = false;
                }
            }
            // Extensions that are not enabled above.
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                self.end_line();
                self.loose = true;
            }
            Tag::Heading { level, .. } => {
                self.break_block();
                self.para = Para::Heading(match level {
                    HeadingLevel::H1 => 0,
                    HeadingLevel::H2 => 1,
                    HeadingLevel::H3 => 2,
                    HeadingLevel::H4 => 3,
                    HeadingLevel::H5 => 4,
                    HeadingLevel::H6 => 5,
                });
            }
            Tag::BlockQuote(_) => {
                self.break_block();
                self.open_container(|r| Container::Block(r.quote_block()));
                self.quotes += 1;
            }
            Tag::CodeBlock(CodeBlockKind::Indented | CodeBlockKind::Fenced(_))
            | Tag::MetadataBlock(_)
            | Tag::HtmlBlock => {
                self.break_block();
                self.raw = Some(String::new());
            }
            Tag::List(first) => {
                self.end_line();
                self.flush_marker();
                self.open_container(|_| Container::List(first));
            }
            Tag::Item => {
                self.end_line();
                self.loose = false;
                if self.too_deep > 0 {
                    self.marker = Some("•".into());
                } else if let Some(Container::List(next)) = self.stack.last_mut() {
                    self.marker = Some(match next {
                        Some(n) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        None => "•".into(),
                    });
                }
            }
            Tag::Table(aligns) => {
                self.break_block();
                let table = NSTextTable::new();
                table.setNumberOfColumns(aligns.len());
                table.setCollapsesBorders(true);
                margin(&table, NSRectEdge::MinX, self.indent());
                self.table = Some(Table { table, aligns, row: 0, col: 0 });
            }
            Tag::TableHead => self.bold += 1,
            Tag::TableRow => {}
            Tag::TableCell => {
                if let Some((block, align)) = self.cell_block() {
                    self.stack.push(Container::Block(block));
                    self.para = Para::Cell(align);
                }
            }
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { link_type, dest_url, .. } => self.links.push(match link_type {
                LinkType::Email => format!("mailto:{dest_url}"),
                _ => dest_url.to_string(),
            }),
            Tag::Image { dest_url, .. } => self.image = Some((dest_url.to_string(), String::new())),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.end_line(),
            TagEnd::Heading(_) => {
                self.end_line();
                self.para = Para::Body;
            }
            TagEnd::BlockQuote(_) => {
                self.end_line();
                self.close_container();
                self.quotes -= 1;
            }
            TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                let code = self.raw.take().unwrap_or_default();
                self.stack.push(Container::Block(self.code_block()));
                self.para = Para::Code;
                self.mono = true;
                self.push(code.strip_suffix('\n').unwrap_or(&code));
                self.end_line();
                self.mono = false;
                self.stack.pop();
                self.gap();
            }
            TagEnd::HtmlBlock => {
                let html = self.raw.take().unwrap_or_default();
                let html = html.trim();
                if !html.is_empty() && !html.starts_with("<!--") {
                    self.dim = true;
                    self.push(&html.replace('\n', LINE_BREAK));
                    self.end_line();
                    self.dim = false;
                }
            }
            TagEnd::List(_) => {
                self.end_line();
                self.close_container();
                if !self.stack.iter().any(|c| matches!(c, Container::List(_))) {
                    self.loose = true;
                    self.widen_last_gap();
                }
            }
            TagEnd::Item => {
                self.flush_marker();
                self.end_line();
                // Text after a nested list belongs to the outer, tight item.
                self.loose = false;
            }
            TagEnd::Table => {
                self.table = None;
                self.gap();
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if tag == TagEnd::TableHead {
                    self.bold -= 1;
                }
                if let Some(t) = &mut self.table {
                    t.row += 1;
                    t.col = 0;
                }
            }
            TagEnd::TableCell => {
                self.begin_line();
                self.end_line();
                self.stack.pop();
                self.para = Para::Body;
                if let Some(t) = &mut self.table {
                    t.col += 1;
                }
            }
            TagEnd::Emphasis => self.italic -= 1,
            TagEnd::Strong => self.bold -= 1,
            TagEnd::Strikethrough => self.strike -= 1,
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some((dest, alt)) = self.image.take() {
                    self.push_image(&dest, &alt);
                }
            }
            _ => {}
        }
    }

    fn open_container(&mut self, make: impl Fn(&Self) -> Container) {
        if self.stack.len() < MAX_DEPTH {
            self.stack.push(make(self));
        } else {
            self.too_deep += 1;
        }
    }

    fn close_container(&mut self) {
        if self.too_deep > 0 {
            self.too_deep -= 1;
        } else {
            self.stack.pop();
        }
    }

    /// Leaves space after a filled block, whose own margin would be painted too.
    fn gap(&mut self) {
        self.para = Para::Gap;
        self.begin_line();
        self.end_line();
        self.para = Para::Body;
    }

    /// Finishes the current line before a block that can't share it.
    fn break_block(&mut self) {
        self.end_line();
        self.flush_marker();
        self.end_line();
    }

    /// Writes a bullet that has no text of its own.
    fn flush_marker(&mut self) {
        if self.marker.is_some() {
            self.begin_line();
            self.end_line();
        }
    }

    fn begin_line(&mut self) {
        if self.line.is_some() {
            return;
        }
        let marker = self.marker.take();
        self.line = Some(self.paragraph_style(marker.is_some()));
        self.line_start = self.out.length();
        if let Some(m) = marker {
            self.append(&format!("{m}\t"));
        }
    }

    fn end_line(&mut self) {
        if self.line.is_some() {
            self.append("\n");
            self.line = None;
        }
    }

    fn push(&mut self, text: &str) {
        if let Some((_, alt)) = &mut self.image {
            alt.push_str(text);
        } else if let Some(raw) = &mut self.raw {
            raw.push_str(text);
        } else {
            self.begin_line();
            self.append(text);
        }
    }

    fn append(&self, text: &str) {
        let attributes = self.attributes();
        let s = unsafe {
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                &NSString::from_str(text),
                Some(&attributes),
            )
        };
        self.out.appendAttributedString(&s);
    }

    fn attributes(&self) -> Retained<NSMutableDictionary<NSString, AnyObject>> {
        let d = NSMutableDictionary::<NSString, AnyObject>::new();
        unsafe {
            d.insert(NSFontAttributeName, &self.font());
            let color = if self.dim || self.quotes > 0 || self.para == Para::Heading(5) {
                NSColor::secondaryLabelColor()
            } else {
                NSColor::labelColor()
            };
            d.insert(NSForegroundColorAttributeName, &color);
            if let Some(style) = &self.line {
                d.insert(NSParagraphStyleAttributeName, style);
            }
            if self.mono && self.para != Para::Code {
                d.insert(NSBackgroundColorAttributeName, &NSColor::quaternaryLabelColor());
            }
            if self.strike > 0 {
                d.insert(NSStrikethroughStyleAttributeName, &NSNumber::new_isize(1));
            }
            if let Some(link) = self.links.last().filter(|l| is_web_link(l) || !has_scheme(l)) {
                d.insert(NSLinkAttributeName, &NSString::from_str(link));
            }
        }
        d
    }

    fn font(&self) -> Retained<NSFont> {
        let (size, heading) = match self.para {
            Para::Heading(n) => ([27.0, 21.0, 17.5, 15.0, 14.0, 13.0][n], true),
            Para::Rule | Para::Gap => (1.0, false),
            _ => (BODY, false),
        };
        let bold = heading || self.bold > 0;
        let font = unsafe {
            let weight = if bold { NSFontWeightSemibold } else { NSFontWeightRegular };
            if self.mono {
                NSFont::monospacedSystemFontOfSize_weight(size * 0.9, weight)
            } else {
                NSFont::systemFontOfSize_weight(size, weight)
            }
        };
        if self.italic == 0 {
            return font;
        }
        let descriptor = font.fontDescriptor();
        let traits = descriptor.symbolicTraits() | NSFontDescriptorSymbolicTraits::TraitItalic;
        NSFont::fontWithDescriptor_size(&descriptor.fontDescriptorWithSymbolicTraits(traits), 0.0)
            .unwrap_or(font)
    }

    /// List nesting since the innermost block, as a left indent.
    fn indent(&self) -> f64 {
        let depth = self.stack.iter().rev().take_while(|c| matches!(c, Container::List(_))).count();
        depth as f64 * INDENT
    }

    fn paragraph_style(&self, marker: bool) -> Retained<NSParagraphStyle> {
        let p = NSMutableParagraphStyle::new();
        let indent = self.indent();
        p.setHeadIndent(indent);
        p.setFirstLineHeadIndent(if marker { indent - INDENT + 6.0 } else { indent });
        let tab = unsafe {
            NSTextTab::initWithTextAlignment_location_options(
                NSTextTab::alloc(),
                NSTextAlignment::Natural,
                indent,
                &NSDictionary::new(),
            )
        };
        if marker {
            p.setTabStops(Some(&NSArray::from_retained_slice(&[tab])));
        }
        match self.para {
            Para::Body => {
                p.setLineSpacing(3.0);
                p.setParagraphSpacing(if self.loose { 11.0 } else { 4.0 });
            }
            Para::Heading(n) => {
                if self.out.length() > 0 {
                    p.setParagraphSpacingBefore([18.0, 16.0, 12.0, 8.0, 6.0, 6.0][n]);
                }
                p.setParagraphSpacing(8.0);
            }
            Para::Code => p.setLineSpacing(2.0),
            Para::Cell(align) => p.setAlignment(align),
            Para::Gap => p.setParagraphSpacing(10.0),
            Para::Rule => {}
        }
        let blocks: Vec<_> = self
            .stack
            .iter()
            .filter_map(|c| match c {
                Container::Block(b) => Some(b.clone()),
                Container::List(_) => None,
            })
            .collect();
        p.setTextBlocks(&NSArray::from_retained_slice(&blocks));
        p.into_super()
    }

    /// Gives the last line of a finished list the same gap as a paragraph.
    fn widen_last_gap(&self) {
        let end = self.out.length();
        if self.line_start >= end {
            return;
        }
        unsafe {
            let range = NSRange::new(self.line_start, end - self.line_start);
            let Some(style) = self.out.attribute_atIndex_effectiveRange(
                NSParagraphStyleAttributeName,
                self.line_start,
                std::ptr::null_mut(),
            ) else {
                return;
            };
            let Ok(style) = style.downcast::<NSParagraphStyle>() else { return };
            let wide = style.mutableCopy();
            wide.setParagraphSpacing(11.0);
            self.out.addAttribute_value_range(NSParagraphStyleAttributeName, &wide, range);
        }
    }

    fn code_block(&self) -> Retained<NSTextBlock> {
        let b = full_width_block();
        b.setBackgroundColor(Some(&NSColor::quaternarySystemFillColor()));
        padding(&b, 10.0);
        margin(&b, NSRectEdge::MinX, self.indent());
        b
    }

    fn quote_block(&self) -> Retained<NSTextBlock> {
        let b = full_width_block();
        set_width(&b, 3.0, NSTextBlockLayer::Border, NSRectEdge::MinX);
        b.setBorderColor(Some(&NSColor::tertiaryLabelColor()));
        set_width(&b, 12.0, NSTextBlockLayer::Padding, NSRectEdge::MinX);
        margin(&b, NSRectEdge::MaxY, 8.0);
        margin(&b, NSRectEdge::MinX, self.indent());
        b
    }

    fn rule_block(&self) -> Retained<NSTextBlock> {
        let b = full_width_block();
        set_width(&b, 1.0, NSTextBlockLayer::Border, NSRectEdge::MinY);
        b.setBorderColor(Some(&NSColor::separatorColor()));
        margin(&b, NSRectEdge::MinY, 8.0);
        margin(&b, NSRectEdge::MaxY, 12.0);
        b
    }

    fn cell_block(&self) -> Option<(Retained<NSTextBlock>, NSTextAlignment)> {
        let t = self.table.as_ref()?;
        let b = NSTextTableBlock::initWithTable_startingRow_rowSpan_startingColumn_columnSpan(
            NSTextTableBlock::alloc(),
            &t.table,
            t.row,
            1,
            t.col,
            1,
        );
        b.setWidth_type_forLayer(1.0, NSTextBlockValueType::AbsoluteValueType, NSTextBlockLayer::Border);
        b.setBorderColor(Some(&NSColor::separatorColor()));
        padding(&b, 6.0);
        if t.row == 0 {
            b.setBackgroundColor(Some(&NSColor::quaternarySystemFillColor()));
        }
        let align = match t.aligns.get(t.col as usize) {
            Some(Alignment::Center) => NSTextAlignment::Center,
            Some(Alignment::Right) => NSTextAlignment::Right,
            _ => NSTextAlignment::Natural,
        };
        Some((b.into_super(), align))
    }

    fn push_image(&mut self, dest: &str, alt: &str) {
        let Some(image) = self.load_image(dest) else {
            // Remote, missing or not allowed: show the alt text, linked to the image.
            let label = if alt.is_empty() { dest } else { alt };
            let linked = !self.links.is_empty();
            if !linked {
                self.links.push(dest.to_string());
            }
            self.push(label);
            if !linked {
                self.links.pop();
            }
            return;
        };
        self.begin_line();
        let size = image.size();
        let scale = (self.width / size.width.max(1.0)).min(1.0);
        let attachment = NSTextAttachment::new();
        attachment.setImage(Some(&image));
        attachment.setBounds(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(size.width * scale, size.height * scale),
        ));
        let s = NSAttributedString::attributedStringWithAttachment(&attachment);
        let start = self.out.length();
        self.out.appendAttributedString(&s);
        unsafe {
            self.out.addAttributes_range(
                &self.attributes(),
                NSRange::new(start, self.out.length() - start),
            );
        }
    }

    /// Loads an image from an allowed folder. The path is checked as text, before anything
    /// touches it, because looking up a path such as `/net/host` can contact that host.
    /// Reading refuses symlinks, which could lead to the same place.
    fn load_image(&self, dest: &str) -> Option<Retained<NSImage>> {
        let path = without_dots(&local_path(dest, self.base)?);
        let mut allowed = self.base.into_iter().chain(self.folders.iter().map(PathBuf::as_path));
        // A folder without a parent is the whole disk.
        if !allowed.any(|f| f.parent().is_some() && path.starts_with(f)) {
            return None;
        }
        let (bytes, _) = file::read(&path, MAX_IMAGE).ok()?;
        NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes))
    }
}

/// Resolves a link or image destination to a file path, or `None` if it is a URL,
/// an in-page anchor, or relative with nothing to be relative to.
pub fn local_path(dest: &str, base: Option<&Path>) -> Option<PathBuf> {
    let dest = dest.split(['#', '?']).next()?;
    if dest.is_empty() || dest.starts_with("//") || has_scheme(dest) {
        return None;
    }
    let decoded = NSString::from_str(dest)
        .stringByRemovingPercentEncoding()
        .map_or_else(|| dest.to_string(), |s| s.to_string());
    let path = Path::new(&decoded);
    if path.is_absolute() { Some(path.to_path_buf()) } else { Some(base?.join(path)) }
}

/// Removes `.` and `..` from an absolute path without looking at the disk.
fn without_dots(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            _ => out.push(part),
        }
    }
    out
}

/// The only links that may leave the app: a file: or custom-scheme link in someone else's
/// document could otherwise launch things.
pub fn is_web_link(link: &str) -> bool {
    let lower = link.to_ascii_lowercase();
    ["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s))
}

fn has_scheme(s: &str) -> bool {
    let s = s.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    s.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

fn full_width_block() -> Retained<NSTextBlock> {
    let b = NSTextBlock::new();
    b.setContentWidth_type(100.0, NSTextBlockValueType::PercentageValueType);
    b
}

fn set_width(b: &NSTextBlock, value: f64, layer: NSTextBlockLayer, edge: NSRectEdge) {
    b.setWidth_type_forLayer_edge(value, NSTextBlockValueType::AbsoluteValueType, layer, edge);
}

fn margin(b: &NSTextBlock, edge: NSRectEdge, value: f64) {
    set_width(b, value, NSTextBlockLayer::Margin, edge);
}

fn padding(b: &NSTextBlock, value: f64) {
    b.setWidth_type_forLayer(value, NSTextBlockValueType::AbsoluteValueType, NSTextBlockLayer::Padding);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(src: &str) -> String {
        render(src, None, &[], 500.0).string().to_string()
    }

    fn attr<T: objc2::DowncastTarget>(src: &str, needle: &str, name: &NSString) -> Option<Retained<T>> {
        let s = render(src, None, &[], 500.0);
        let at = s.string().rangeOfString(&NSString::from_str(needle)).location;
        unsafe { s.attribute_atIndex_effectiveRange(name, at, std::ptr::null_mut()) }?.downcast().ok()
    }

    #[test]
    fn blocks_and_lists() {
        assert_eq!(text("# Hi\n\none\ntwo\n\nthree"), "Hi\none two\nthree\n");
        assert_eq!(text("- a\n- b\n  - c\n\n1. x\n2. y"), "•\ta\n•\tb\n•\tc\n1.\tx\n2.\ty\n");
        assert_eq!(text("- a\n\n  more\n\n- b"), "•\ta\nmore\n•\tb\n");
        assert_eq!(text("- [ ] todo\n- [x] done"), "☐\ttodo\n☑\tdone\n");
        assert_eq!(text("-\n- b"), "•\t\n•\tb\n");
        assert_eq!(text("```rs\nfn a() {\n\n}\n```\nafter"), "fn a() {\n\n}\n\nafter\n");
        assert_eq!(text("| a | b |\n|---|--:|\n| 1 |  |"), "a\nb\n1\n\n\n");
        assert_eq!(text("a<br>b <!-- no -->"), "a\u{2028}b \n");
        assert_eq!(text("<!-- hidden -->\n\nx"), "x\n");
        assert_eq!(text("---\nname: x\n---\n\n# T"), "name: x\n\nT\n");
        assert_eq!(text(""), "");
    }

    #[test]
    fn inline_styles() {
        let font = |src, needle| {
            attr::<NSFont>(src, needle, unsafe { NSFontAttributeName }).unwrap().fontDescriptor().symbolicTraits()
        };
        assert!(font("a **b** c", "b").contains(NSFontDescriptorSymbolicTraits::TraitBold));
        assert!(!font("a **b** c", "c").contains(NSFontDescriptorSymbolicTraits::TraitBold));
        assert!(font("a *b* c", "b").contains(NSFontDescriptorSymbolicTraits::TraitItalic));
        assert!(font("a `b` c", "b").contains(NSFontDescriptorSymbolicTraits::TraitMonoSpace));
        let link = |src, needle| {
            attr::<NSString>(src, needle, unsafe { NSLinkAttributeName }).map(|s| s.to_string())
        };
        assert_eq!(link("[t](https://e.com)", "t").as_deref(), Some("https://e.com"));
        assert_eq!(link("<a@b.co>", "a@b").as_deref(), Some("mailto:a@b.co"));
        assert_eq!(link("![alt](https://e.com/i.png)", "alt").as_deref(), Some("https://e.com/i.png"));
    }

    #[test]
    fn unbalanced_or_odd_input_does_not_panic() {
        for s in ["> - ```\n> x", "| a |\n|---|\n| b | c | d |", "![](", "- > # x\n  1. y", "***", "[a]: b", "<div>\n- x"] {
            render(s, None, &[], 500.0);
        }
    }

    #[test]
    fn images_load_only_from_allowed_folders() {
        const ATTACHMENT: &str = "\u{fffc}";
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("smd-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let png = include_bytes!("../examples/logo.png");
        for p in ["docs/in.png", "up.png"] {
            std::fs::write(dir.join(p), png).unwrap();
        }
        std::os::unix::fs::symlink(dir.join("up.png"), dir.join("docs/link.png")).unwrap();
        let docs = dir.join("docs");
        let shown = |dest: &str, folders: &[PathBuf]| {
            render(&format!("![alt]({dest})"), Some(&docs), folders, 500.0).string().to_string().contains(ATTACHMENT)
        };
        assert!(shown("in.png", &[]));
        assert!(shown("./x/../in.png", &[]));
        assert!(!shown("../up.png", &[]));
        assert!(shown("../up.png", &[dir.clone()]));
        assert!(shown(dir.join("up.png").to_str().unwrap(), &[dir.clone()]));
        assert!(!shown("link.png", &[dir.clone()]), "links are not followed");
        assert!(!shown("../up.png", &["/".into()]), "the whole disk is not a folder to allow");
        for bad in ["/net/host/x.png", "../../../../../../../../net/host/x.png", "/dev/zero", "%00", "in.png%00"] {
            assert!(!shown(bad, &[dir.clone()]), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Each of these froze the app or used gigabytes of memory.
    #[test]
    fn hostile_documents_do_not_freeze_the_preview() {
        let table = "|a".repeat(512) + "|\n" + &"|-".repeat(512) + "|\n" + &"|a|\n".repeat(510) + "\n";
        let quoted = table.lines().map(|l| format!("> {l}\n")).collect::<String>() + "\n";
        let cases = [
            ("metadata", "---\t\n".repeat(50_000)),
            ("metadata at start", "---\nx\n".to_string() + &"---\t\nx\n\n".repeat(20_000)),
            ("title", "[a](b \"\n".to_string() + &"x\n".repeat(200_000) + "\")"),
            ("title, CR", "[a](b \"\r".to_string() + &"x\r".repeat(200_000) + "\")"),
            ("quotes", ">".repeat(200_000) + "a\n" + &"a\n\n".repeat(100_000)),
            ("lists", "+ ".repeat(100_000) + "```\n" + &"\n".repeat(200_000)),
            ("tables", table.repeat(20)),
            ("tables, CRLF", table.repeat(20).replace('\n', "\r\n")),
            ("quoted tables", quoted.repeat(20)),
            ("huge", "word\n\n".repeat(1_000_000)),
        ];
        for (name, src) in cases {
            let start = std::time::Instant::now();
            let length = render(&src, None, &[], 500.0).length();
            assert!(length <= 2 * src.len(), "{name}: {length} characters from {}", src.len());
            assert!(start.elapsed().as_secs() < 15, "{name} took {:?}", start.elapsed());
        }
    }

    #[test]
    fn ordinary_large_documents_keep_their_preview() {
        let tables = Options::ENABLE_TABLES;
        let has = |src: &str| safe_options(src).map(|o| o.contains(tables));
        assert_eq!(has(&"Some *text* with a [link](x.md).\n\n".repeat(60_000)), Some(true));
        assert_eq!(has(&"- an item\n    - a nested item\n".repeat(8_000)), Some(true));
        assert_eq!(has(&("|a|b|c|d|\n|-|-|-|-|\n".to_string() + &"|1|2|3|4|\n".repeat(10_000))), Some(true));
        assert_eq!(has(&"fn main() {\n                    let x = 1;\n}\n".repeat(8_000)), Some(true));
    }

    #[test]
    fn front_matter_only_at_the_start() {
        assert_eq!(front_matter("---\na: 1\n---\n# H"), (Some("a: 1\n"), "# H"));
        assert_eq!(front_matter("---\r\na: 1\r\n...\r\nx"), (Some("a: 1\r\n"), "x"));
        for none in ["", "---", "---\n", "---\n---\n", "---\n\na\n---\n", "---\na: 1\n", "x\n---\na\n---\n"] {
            assert_eq!(front_matter(none), (None, none));
        }
    }

    #[test]
    fn only_safe_links_can_be_opened() {
        let linked = |dest: &str| {
            let s = render(&format!("[x](<{dest}>)"), None, &[], 500.0);
            unsafe { s.attribute_atIndex_effectiveRange(NSLinkAttributeName, 0, std::ptr::null_mut()) }.is_some()
        };
        for ok in ["https://a.b", "HTTP://a.b", "mailto:a@b", "notes.md", "../a%20b.md", "#part"] {
            assert!(linked(ok), "{ok}");
        }
        for bad in ["file:///System/Applications/Calculator.app", "smb://host/x", "x-app:run", " file:///x"] {
            assert!(!linked(bad), "{bad}");
        }
    }

    #[test]
    fn deep_nesting_is_bounded() {
        for (pattern, depth) in [("> - ", 25_000), ("> ", 50_000), ("- ", 50_000), ("1. > ", 20_000)] {
            let start = std::time::Instant::now();
            let s = render(&(pattern.repeat(depth) + "end\n\nafter"), None, &[], 500.0);
            assert!(s.string().to_string().ends_with("end\nafter\n"), "{pattern}");
            assert!(start.elapsed().as_secs() < 20, "{pattern} took {:?}", start.elapsed());
            let style = |at| unsafe {
                s.attribute_atIndex_effectiveRange(NSParagraphStyleAttributeName, at, std::ptr::null_mut())
                    .unwrap().downcast::<NSParagraphStyle>().unwrap()
            };
            assert!(style(s.length() - 9).textBlocks().len() <= MAX_DEPTH);
            assert_eq!(style(s.length() - 2).textBlocks().len(), 0, "nesting is closed again");
        }
    }

    #[test]
    fn paths() {
        let base = Some(Path::new("/docs"));
        assert_eq!(local_path("a%20b.md#top", base), Some("/docs/a b.md".into()));
        assert_eq!(local_path("/x.png", None), Some("/x.png".into()));
        assert_eq!(local_path("x.png", None), None);
        assert_eq!(local_path("https://e.com/x.png", base), None);
        assert_eq!(local_path("file:///etc/passwd", base), None);
        assert_eq!(local_path("#top", base), None);
    }
}
