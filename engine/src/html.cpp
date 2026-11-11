// HTML to Markdown, for fetch_page: a tolerant tokenizer, a small tree builder and a renderer.
//
// The public header lists what is converted. Where it leaves a choice open, this file makes it as
// follows (each has a test):
//   - <main> wins over <article>. Without a <main>, every outermost <article> is rendered, in
//     document order. If the chosen part renders to nothing, the whole document is rendered.
//   - "Top level" for <nav>, <header>, <footer> and <aside> means reached through nothing but
//     <div>, <form> and unknown wrappers. Inside a section, a list, a table and so on they stay.
//   - Form controls are input, button, select, datalist, option, optgroup and textarea. The other
//     content of a form stays.
//   - <br> is a plain line break inside its paragraph; two in a row end the paragraph.
//   - Emphasis is *x*, strong is **x**, deleted text (del, s, strike) is ~~x~~. Two elements of
//     one kind with nothing between them are written as one. kbd, samp and tt are inline code
//     like <code>.
//   - A link with nowhere safe to point (no href, javascript:, data:, vbscript:) is written as its
//     text; an image like that as its alt text. <base href> is honoured as browsers do.
//   - A table becomes a pipe table when it has two to 512 columns and no cell holds a block (a
//     list, a heading, <pre>, a quote, a rule or another table). Any other table is a layout
//     table: its cells are rendered as blocks, in order. The first row is the header whatever its
//     cells are; it is padded to the full width, later rows may be short. A cell that spans
//     columns or rows leaves empty cells where it reaches, so the columns stay in line.
//   - A fence is one backtick longer than the longest run in the code. Empty lines at both ends
//     of the code and trailing whitespace on its lines are removed, and more than two empty lines
//     in a row are cut to two, so the output never has three blank lines together.
//   - Text is escaped only where Markdown would read it as markup: "*" unless it stands alone,
//     "_" only at a word edge (snake_case is left alone), "#", "-", "+", ">" and "1." only at the
//     start of a line, "<" only before something tag-like, "&" only before something
//     entity-like, "[" and "]" only inside link text, "(" only after "]".
//   - A no-break space is kept, but a paragraph, heading, list item or cell holding nothing else
//     is dropped.
//   - Control characters never reach the output, written or as character references (see
//     html_internal.hpp), so the Markdown is valid UTF-8 that is safe to print.
//   - The title is compared with the plain text of a heading that is the very first thing written.
//
// Limits: 32 MiB of input, 64 MiB of output and eight million nodes (RCE_E_LIMIT beyond). Elements
// nested deeper than 512 are flattened, and quotes and lists deeper than 24 lose their prefix.
// Formatting elements closed out of order end at the first end tag instead of being reopened as
// browsers do. Neither CSS nor the hidden attribute is read, so content that a
// browser hides is shown. The language of a code block comes only from the class of the <pre> or
// of its <code> child. An unclosed <svg>, <template>, <noscript>, <select> or <button> hides what
// follows it up to the end of the element it is in.
#include "html_internal.hpp"

#include <algorithm>
#include <array>
#include <initializer_list>
#include <iterator>
#include <utility>

namespace rce::html {
namespace {

constexpr size_t kNone = static_cast<size_t>(-1);
constexpr std::string_view kNbsp = "\xC2\xA0";

// ---- small helpers ------------------------------------------------------------------------------

// Is `text` the word `lower`, whatever its case?
bool iequals(std::string_view text, std::string_view lower) {
  if (text.size() != lower.size()) return false;
  for (size_t i = 0; i < text.size(); i++) {
    if (to_lower(static_cast<unsigned char>(text[i])) != lower[i]) return false;
  }
  return true;
}

std::string_view rtrim(std::string_view s) {
  while (!s.empty() && (s.back() == ' ' || s.back() == '\t')) s.remove_suffix(1);
  return s;
}

// Nothing to see: only whitespace and no-break spaces.
bool is_blank(std::string_view s) {
  for (size_t i = 0; i < s.size(); i++) {
    if (is_space(static_cast<unsigned char>(s[i]))) continue;
    if (s.substr(i, kNbsp.size()) != kNbsp) return false;
    i++;
  }
  return true;
}

// Runs of whitespace become one space, with none at either end.
std::string collapse(std::string_view s) {
  std::string out;
  bool gap = false;
  for (const char c : s) {
    if (is_space(static_cast<unsigned char>(c))) {
      gap = true;
      continue;
    }
    if (gap && !out.empty()) out += ' ';
    gap = false;
    out += c;
  }
  return out;
}

size_t longest_run(std::string_view s, char c) {
  size_t longest = 0;
  size_t run = 0;
  for (const char x : s) {
    run = x == c ? run + 1 : 0;
    longest = std::max(longest, run);
  }
  return longest;
}

// A small decimal number with nothing around it, or -1.
int64_t parse_uint(std::string_view s) {
  if (s.empty() || s.size() > 9) return -1;
  int64_t value = 0;
  for (const char c : s) {
    if (!is_digit(static_cast<unsigned char>(c))) return -1;
    value = value * 10 + (c - '0');
  }
  return value;
}

// ---- elements -----------------------------------------------------------------------------------

enum class Raw : uint8_t {
  None,
  Text,    // content runs to the matching end tag and is taken as it is (script, style, ...)
  Rcdata,  // the same, but character references are decoded (title, textarea)
};

struct Name {
  constexpr Name(std::string_view name_, Tag tag_, Raw raw_ = Raw::None) : name(name_), tag(tag_), raw(raw_) {}
  std::string_view name;
  Tag tag;
  Raw raw;
};

// Sorted by name for the binary search in find_name.
constexpr Name kNames[] = {
    {"a", Tag::A},
    {"address", Tag::Block},
    {"area", Tag::VoidOther},
    {"article", Tag::Article},
    {"aside", Tag::Aside},
    {"b", Tag::Strong},
    {"base", Tag::Base},
    {"basefont", Tag::VoidOther},
    {"bgsound", Tag::VoidOther},
    {"blockquote", Tag::Blockquote},
    {"body", Tag::Body},
    {"br", Tag::Br},
    {"button", Tag::Button},
    {"caption", Tag::Caption},
    {"center", Tag::Div},
    {"code", Tag::Code},
    {"col", Tag::VoidOther},
    {"colgroup", Tag::Colgroup},
    {"datalist", Tag::Select},
    {"dd", Tag::Dd},
    {"del", Tag::Del},
    {"details", Tag::Block},
    {"dialog", Tag::Block},
    {"dir", Tag::Ul},
    {"div", Tag::Div},
    {"dl", Tag::Dl},
    {"dt", Tag::Dt},
    {"em", Tag::Em},
    {"embed", Tag::VoidOther},
    {"fieldset", Tag::Block},
    {"figcaption", Tag::Block},
    {"figure", Tag::Block},
    {"footer", Tag::Footer},
    {"form", Tag::Form},
    {"frame", Tag::VoidOther},
    {"h1", Tag::H1},
    {"h2", Tag::H2},
    {"h3", Tag::H3},
    {"h4", Tag::H4},
    {"h5", Tag::H5},
    {"h6", Tag::H6},
    {"head", Tag::Head},
    {"header", Tag::Header},
    {"hgroup", Tag::Block},
    {"hr", Tag::Hr},
    {"html", Tag::Html},
    {"i", Tag::Em},
    {"iframe", Tag::Script, Raw::Text},
    {"img", Tag::Img},
    {"input", Tag::VoidOther},
    {"kbd", Tag::Code},
    {"keygen", Tag::VoidOther},
    {"legend", Tag::Block},
    {"li", Tag::Li},
    {"link", Tag::VoidOther},
    {"listing", Tag::Pre},
    {"main", Tag::Main},
    {"menu", Tag::Ul},
    {"meta", Tag::VoidOther},
    {"nav", Tag::Nav},
    {"noembed", Tag::Script, Raw::Text},
    {"noframes", Tag::Script, Raw::Text},
    {"noscript", Tag::Noscript},
    {"ol", Tag::Ol},
    {"optgroup", Tag::Optgroup},
    {"option", Tag::Option},
    {"p", Tag::P},
    {"param", Tag::VoidOther},
    {"pre", Tag::Pre},
    {"s", Tag::Del},
    {"samp", Tag::Code},
    {"script", Tag::Script, Raw::Text},
    {"section", Tag::Section},
    {"select", Tag::Select},
    {"source", Tag::VoidOther},
    {"strike", Tag::Del},
    {"strong", Tag::Strong},
    {"style", Tag::Script, Raw::Text},
    {"summary", Tag::Block},
    {"svg", Tag::Svg},
    {"table", Tag::Table},
    {"tbody", Tag::Tbody},
    {"td", Tag::Td},
    {"template", Tag::Template},
    {"textarea", Tag::Textarea, Raw::Rcdata},
    {"tfoot", Tag::Tbody},
    {"th", Tag::Th},
    {"thead", Tag::Tbody},
    {"title", Tag::Title, Raw::Rcdata},
    {"tr", Tag::Tr},
    {"track", Tag::VoidOther},
    {"tt", Tag::Code},
    {"ul", Tag::Ul},
    {"wbr", Tag::VoidOther},
    {"xmp", Tag::Pre, Raw::Text},
};

constexpr size_t kLongestName = 10;  // "blockquote", "figcaption"

constexpr bool names_ok() {
  for (size_t i = 0; i < std::size(kNames); i++) {
    if (kNames[i].name.size() > kLongestName) return false;
    if (i > 0 && !(kNames[i - 1].name < kNames[i].name)) return false;
  }
  return true;
}
static_assert(names_ok(), "kNames must be sorted, with no name twice or longer than kLongestName");

const Name* find_name(std::string_view written) {
  if (written.size() > kLongestName) return nullptr;
  char lower[kLongestName];
  for (size_t i = 0; i < written.size(); i++) lower[i] = to_lower(static_cast<unsigned char>(written[i]));
  const std::string_view name(lower, written.size());
  const Name* const end = std::end(kNames);
  const Name* it = std::lower_bound(std::begin(kNames), end, name,
                                    [](const Name& n, std::string_view key) { return n.name < key; });
  return it != end && it->name == name ? it : nullptr;
}

enum : uint8_t {
  kVoid = 1,     // never has content or an end tag
  kBlock = 2,    // starts and ends a line of its own
  kClosesP = 4,  // its start tag ends an open paragraph
  kDrop = 8,     // nothing inside it is shown
};

constexpr uint8_t props(Tag tag) {
  switch (tag) {
    case Tag::VoidOther:
    case Tag::Base:
      return kVoid | kDrop;
    case Tag::Br:
    case Tag::Img:
      return kVoid;
    case Tag::Hr:
      return kVoid | kBlock | kClosesP;
    case Tag::Script:
    case Tag::Noscript:
    case Tag::Template:
    case Tag::Svg:
    case Tag::Button:
    case Tag::Select:
    case Tag::Option:
    case Tag::Optgroup:
    case Tag::Textarea:
    case Tag::Title:
    case Tag::Colgroup:
      return kDrop;
    case Tag::Article:
    case Tag::Aside:
    case Tag::Block:
    case Tag::Blockquote:
    case Tag::Dd:
    case Tag::Div:
    case Tag::Dl:
    case Tag::Dt:
    case Tag::Footer:
    case Tag::Form:
    case Tag::H1:
    case Tag::H2:
    case Tag::H3:
    case Tag::H4:
    case Tag::H5:
    case Tag::H6:
    case Tag::Header:
    case Tag::Li:
    case Tag::Main:
    case Tag::Nav:
    case Tag::Ol:
    case Tag::P:
    case Tag::Pre:
    case Tag::Section:
    case Tag::Table:
    case Tag::Ul:
      return kBlock | kClosesP;
    case Tag::Caption:
    case Tag::Tr:
      return kBlock;
    default:
      return 0;
  }
}

constexpr bool is_heading(Tag tag) { return tag >= Tag::H1 && tag <= Tag::H6; }
constexpr size_t index_of(Tag tag) { return static_cast<size_t>(tag); }

// The attribute of `tag` called `name` that the renderer will want, if it is one.
AttrKey wanted_attribute(Tag tag, std::string_view name) {
  switch (tag) {
    case Tag::A:
    case Tag::Base:
      return iequals(name, "href") ? AttrKey::Href : AttrKey::None;
    case Tag::Img:
      if (iequals(name, "src")) return AttrKey::Src;
      return iequals(name, "alt") ? AttrKey::Alt : AttrKey::None;
    case Tag::Pre:
    case Tag::Code:
      return iequals(name, "class") ? AttrKey::Class : AttrKey::None;
    case Tag::Ol:
      return iequals(name, "start") ? AttrKey::Start : AttrKey::None;
    case Tag::Td:
    case Tag::Th:
      if (iequals(name, "colspan")) return AttrKey::Colspan;
      return iequals(name, "rowspan") ? AttrKey::Rowspan : AttrKey::None;
    default:
      return AttrKey::None;
  }
}

// ---- tokenizer ----------------------------------------------------------------------------------

// Cuts the input into text, start tags and end tags. Comments, the doctype and processing
// instructions are skipped. Text goes straight into Doc::text, decoded and cleaned. Nothing here
// looks back, and every search continues from where the last one stopped, so the whole input is
// read once.
class Tokenizer {
 public:
  enum class Kind { Eof, Text, Start, End };

  Tokenizer(std::string_view in, Doc& doc) : in_(in), doc_(doc) {}

  Kind next();

  Tag tag() const { return tag_; }                               // after Start or End
  bool raw() const { return pending_raw_ != Raw::None; }         // after Start: raw content follows
  bool self_closing() const { return self_closing_; }            // after Start
  const std::vector<Attr>& attributes() const { return attrs_; }  // after Start
  uint32_t text_off() const { return text_off_; }                // after Text
  uint32_t text_len() const { return text_len_; }

 private:
  bool markup_at(size_t i) const;
  bool text_run();
  bool raw_text();
  size_t raw_end() const;
  bool declaration();
  void skip_comment();
  bool start_tag();
  bool end_tag();
  size_t read_name(size_t p);
  bool read_attributes(size_t& p, bool keep);
  void keep_attribute(std::string_view name, std::string_view value);

  void skip_past(char c) {
    const size_t at = in_.find(c, pos_);
    pos_ = at == std::string_view::npos ? in_.size() : at + 1;
  }
  uint32_t mark() const { return static_cast<uint32_t>(doc_.text.size()); }
  // Report the text appended since `from`; false when there was none.
  bool emit(uint32_t from) {
    text_off_ = from;
    text_len_ = mark() - from;
    return text_len_ != 0;
  }

  std::string_view in_;
  Doc& doc_;
  size_t pos_ = 0;
  Tag tag_ = Tag::Other;
  Raw raw_kind_ = Raw::None;     // of the tag just read
  Raw pending_raw_ = Raw::None;  // set after a start tag whose content is raw text
  std::string_view raw_name_;    // the element that content belongs to
  bool self_closing_ = false;
  std::vector<Attr> attrs_;
  uint32_t text_off_ = 0;
  uint32_t text_len_ = 0;
};

Tokenizer::Kind Tokenizer::next() {
  if (pending_raw_ != Raw::None && raw_text()) return Kind::Text;
  while (pos_ < in_.size()) {
    if (!markup_at(pos_)) {
      if (text_run()) return Kind::Text;
      continue;
    }
    switch (in_[pos_ + 1]) {
      case '!':
        if (declaration()) return Kind::Text;
        break;
      case '?':
        skip_past('>');
        break;
      case '/':
        if (end_tag()) return Kind::End;
        break;
      default:
        if (start_tag()) return Kind::Start;
        break;
    }
  }
  return Kind::Eof;
}

// Does markup start at `i`? A "<" followed by anything else is text ("a < b", "<3").
bool Tokenizer::markup_at(size_t i) const {
  if (in_[i] != '<' || i + 1 >= in_.size()) return false;
  const unsigned char c = static_cast<unsigned char>(in_[i + 1]);
  if (c == '/') return i + 2 < in_.size();
  return is_alpha(c) || c == '!' || c == '?';
}

bool Tokenizer::text_run() {
  size_t end = pos_ + 1;  // the character at pos_ is text even when it is "<"
  while (true) {
    end = in_.find('<', end);
    if (end == std::string_view::npos) end = in_.size();
    if (end == in_.size() || markup_at(end)) break;
    end++;
  }
  const uint32_t from = mark();
  append_decoded(doc_.text, in_.substr(pos_, end - pos_), false);
  pos_ = end;
  return emit(from);
}

// Where the raw content of raw_name_ ends: at its end tag, or at the end of the input.
size_t Tokenizer::raw_end() const {
  size_t p = pos_;
  while (true) {
    p = in_.find('<', p);
    if (p == std::string_view::npos) return in_.size();
    const std::string_view rest = in_.substr(p + 1);
    if (rest.size() > raw_name_.size() && rest[0] == '/' && iequals(rest.substr(1, raw_name_.size()), raw_name_)) {
      const size_t after = 1 + raw_name_.size();
      if (after == rest.size()) return p;
      const unsigned char c = static_cast<unsigned char>(rest[after]);
      if (is_space(c) || c == '/' || c == '>') return p;
    }
    p++;
  }
}

bool Tokenizer::raw_text() {
  const Raw kind = pending_raw_;
  pending_raw_ = Raw::None;
  const size_t end = raw_end();
  const std::string_view content = in_.substr(pos_, end - pos_);
  pos_ = end;
  if (tag_ == Tag::Script || tag_ == Tag::Textarea) return false;  // never shown, so never stored
  const uint32_t from = mark();
  if (kind == Raw::Rcdata) {
    append_decoded(doc_.text, content, false);
  } else {
    append_clean(doc_.text, content);
  }
  return emit(from);
}

// "<!...": a comment, a CDATA section (its content is text) or a declaration.
bool Tokenizer::declaration() {
  const std::string_view rest = in_.substr(pos_);
  if (rest.starts_with("<!--")) {
    skip_comment();
    return false;
  }
  constexpr std::string_view kCdata = "<![CDATA[";
  if (rest.starts_with(kCdata)) {
    const size_t start = pos_ + kCdata.size();
    const size_t end = in_.find("]]>", start);
    const uint32_t from = mark();
    append_clean(doc_.text, in_.substr(start, end == std::string_view::npos ? end : end - start));
    pos_ = end == std::string_view::npos ? in_.size() : end + 3;
    return emit(from);
  }
  skip_past('>');
  return false;
}

// A comment ends at "-->" or "--!>"; "<!-->" and "<!--->" are empty comments. Unclosed, it runs
// to the end of the input, as it does in a browser.
void Tokenizer::skip_comment() {
  size_t p = pos_ + 4;
  const std::string_view rest = in_.substr(p);
  if (rest.starts_with(">") || rest.starts_with("->")) {
    pos_ = p + (rest[0] == '>' ? 1 : 2);
    return;
  }
  while (true) {
    p = in_.find("--", p);
    if (p == std::string_view::npos) {
      pos_ = in_.size();
      return;
    }
    size_t q = p + 2;
    if (q < in_.size() && in_[q] == '!') q++;
    if (q < in_.size() && in_[q] == '>') {
      pos_ = q + 1;
      return;
    }
    p++;
  }
}

// Read the tag name that starts at `p`; returns where it ends.
size_t Tokenizer::read_name(size_t p) {
  const size_t start = p;
  while (p < in_.size() && !is_space(static_cast<unsigned char>(in_[p])) && in_[p] != '/' && in_[p] != '>') p++;
  const Name* name = find_name(in_.substr(start, p - start));
  tag_ = name != nullptr ? name->tag : Tag::Other;
  raw_kind_ = name != nullptr ? name->raw : Raw::None;
  if (raw_kind_ != Raw::None) raw_name_ = name->name;
  return p;
}

// A tag cut off by the end of the input is dropped, with everything after its "<".
bool Tokenizer::start_tag() {
  size_t p = read_name(pos_ + 1);
  attrs_.clear();
  if (!read_attributes(p, true)) {
    pos_ = in_.size();
    return false;
  }
  pos_ = p;
  pending_raw_ = raw_kind_;
  return true;
}

bool Tokenizer::end_tag() {
  const unsigned char c = static_cast<unsigned char>(in_[pos_ + 2]);
  if (c == '>') {  // "</>" is nothing at all
    pos_ += 3;
    return false;
  }
  if (!is_alpha(c)) {  // "</3 ...>" is a comment to a browser
    skip_past('>');
    return false;
  }
  size_t p = read_name(pos_ + 2);
  const bool whole = read_attributes(p, false);
  pos_ = whole ? p : in_.size();
  return whole;
}

// Read attributes up to and including the closing ">". Values may be double-quoted,
// single-quoted or bare. Returns false when the input ends first.
bool Tokenizer::read_attributes(size_t& p, bool keep) {
  const size_t n = in_.size();
  auto space_at = [&](size_t i) { return is_space(static_cast<unsigned char>(in_[i])); };
  self_closing_ = false;
  while (true) {
    while (p < n && (space_at(p) || in_[p] == '/')) {
      self_closing_ = in_[p] == '/';
      p++;
    }
    if (p >= n) return false;
    if (in_[p] == '>') {
      p++;
      return true;
    }
    self_closing_ = false;
    const size_t name_start = p++;  // the first character belongs to the name even when it is "="
    while (p < n && !space_at(p) && in_[p] != '/' && in_[p] != '>' && in_[p] != '=') p++;
    const std::string_view name = in_.substr(name_start, p - name_start);
    while (p < n && space_at(p)) p++;
    std::string_view value;
    if (p < n && in_[p] == '=') {
      p++;
      while (p < n && space_at(p)) p++;
      if (p >= n) return false;
      if (in_[p] == '"' || in_[p] == '\'') {
        const size_t close = in_.find(in_[p], p + 1);
        if (close == std::string_view::npos) return false;
        value = in_.substr(p + 1, close - p - 1);
        p = close + 1;
      } else {
        const size_t value_start = p;
        while (p < n && !space_at(p) && in_[p] != '>') p++;
        value = in_.substr(value_start, p - value_start);
      }
    }
    if (keep) keep_attribute(name, value);
  }
}

void Tokenizer::keep_attribute(std::string_view name, std::string_view value) {
  const AttrKey key = wanted_attribute(tag_, name);
  if (key == AttrKey::None) return;
  for (const Attr& seen : attrs_) {
    if (seen.key == key) return;  // the first of a repeated attribute counts
  }
  const uint32_t from = mark();
  append_decoded(doc_.text, value, true);
  attrs_.push_back({key, from, mark() - from});
}

// ---- tree builder -------------------------------------------------------------------------------

// Builds the tree from the tokens. It follows the HTML parsing rules where they matter for
// reading a page: void elements, the end tags that p, li, dt, dd, option, tr, td and th leave
// out, table structure, and stray or crossed end tags. For every tag it keeps the stack positions
// where that tag is open, so finding the element an end tag closes takes constant time however
// deep the stack is.
class Builder {
 public:
  Builder(std::string_view html, Doc& doc, size_t max_nodes) : tok_(html, doc), doc_(doc), max_nodes_(max_nodes) {}
  void run();

 private:
  struct Open {
    uint32_t node;
    uint32_t last_child;
    Tag tag;
  };

  void start_tag(Tag tag);
  void end_tag(Tag tag);
  void text();
  void close_implied(Tag tag);
  uint32_t new_node(Tag tag, uint32_t parent);
  uint32_t append(Tag tag);
  void store_attributes(uint32_t node);
  void open(uint32_t node, Tag tag);
  void pop_to(size_t depth);
  void close(Tag tag, size_t floor);

  Tag top() const { return stack_.back().tag; }
  // The stack position of the innermost open `tag`, or 0 (the root's position) when none is open.
  size_t nearest(Tag tag) const {
    const std::vector<uint32_t>& at = open_at_[index_of(tag)];
    return at.empty() ? 0 : at.back();
  }
  size_t above(std::initializer_list<Tag> tags) const {
    size_t floor = 0;
    for (const Tag tag : tags) floor = std::max(floor, nearest(tag));
    return floor;
  }
  // An end tag never closes anything outside the table cell it is in.
  size_t cell_floor() const { return above({Tag::Table, Tag::Td, Tag::Th, Tag::Caption}); }
  // Where rows sit in the table open at stack position `table`: inside its row group when it
  // has one open, else directly inside it.
  size_t row_level(size_t table) const {
    const size_t inside = table + 1;
    return inside < stack_.size() && stack_[inside].tag == Tag::Tbody ? inside + 1 : inside;
  }

  Tokenizer tok_;
  Doc& doc_;
  const size_t max_nodes_;
  std::vector<Open> stack_;
  std::array<std::vector<uint32_t>, index_of(Tag::Count)> open_at_;
  std::vector<Tag> skipped_;  // elements not opened because of kMaxDepth, innermost last
  uint32_t raw_parent_ = 0;   // the raw-text element whose content is the next text token
  uint32_t title_node_ = 0;   // the <title> that names the document
};

void Builder::run() {
  doc_.nodes.emplace_back();
  stack_.push_back({0, 0, Tag::Root});
  while (true) {
    const Tokenizer::Kind kind = tok_.next();
    if (kind == Tokenizer::Kind::Eof) return;
    if (kind == Tokenizer::Kind::Text) {
      text();
      continue;
    }
    raw_parent_ = 0;
    if (kind == Tokenizer::Kind::Start) {
      start_tag(tok_.tag());
    } else {
      end_tag(tok_.tag());
    }
  }
}

uint32_t Builder::new_node(Tag tag, uint32_t parent) {
  if (doc_.nodes.size() >= max_nodes_) throw LimitExceeded{};
  Node node;
  node.tag = tag;
  node.parent = parent;
  doc_.nodes.push_back(node);
  return static_cast<uint32_t>(doc_.nodes.size() - 1);
}

// Add a node as the last child of the innermost open element.
uint32_t Builder::append(Tag tag) {
  const uint32_t id = new_node(tag, stack_.back().node);
  Open& parent = stack_.back();
  if (parent.last_child != 0) {
    doc_.nodes[parent.last_child].next = id;
  } else {
    doc_.nodes[parent.node].first_child = id;
  }
  parent.last_child = id;
  return id;
}

void Builder::store_attributes(uint32_t node) {
  const std::vector<Attr>& attrs = tok_.attributes();
  if (attrs.empty()) return;
  doc_.nodes[node].off = static_cast<uint32_t>(doc_.attrs.size());
  doc_.nodes[node].len = static_cast<uint32_t>(attrs.size());
  doc_.attrs.insert(doc_.attrs.end(), attrs.begin(), attrs.end());
}

void Builder::open(uint32_t node, Tag tag) {
  if (stack_.size() > kMaxDepth) {
    skipped_.push_back(tag);
    return;
  }
  open_at_[index_of(tag)].push_back(static_cast<uint32_t>(stack_.size()));
  stack_.push_back({node, 0, tag});
}

void Builder::pop_to(size_t depth) {
  // Once a real element closes, the end tags of the skipped ones can no longer be told apart.
  if (stack_.size() > depth) skipped_.clear();
  while (stack_.size() > depth) {
    open_at_[index_of(stack_.back().tag)].pop_back();
    stack_.pop_back();
  }
}

// Close the innermost open `tag`, with everything inside it, if it lies above `floor`.
void Builder::close(Tag tag, size_t floor) {
  const size_t at = nearest(tag);
  if (at > floor) pop_to(at);
}

void Builder::text() {
  if (raw_parent_ == 0) {
    const uint32_t id = append(Tag::Text);
    doc_.nodes[id].off = tok_.text_off();
    doc_.nodes[id].len = tok_.text_len();
    return;
  }
  const uint32_t id = new_node(Tag::Text, raw_parent_);
  doc_.nodes[id].off = tok_.text_off();
  doc_.nodes[id].len = tok_.text_len();
  doc_.nodes[raw_parent_].first_child = id;
  if (raw_parent_ == title_node_) doc_.title = std::string(doc_.text_of(doc_.nodes[id]));
  raw_parent_ = 0;
}

// The end tags HTML lets authors leave out.
void Builder::close_implied(Tag tag) {
  if ((props(tag) & kClosesP) != 0) close(Tag::P, cell_floor());
  switch (tag) {
    case Tag::Li:
      close(Tag::Li, std::max(cell_floor(), above({Tag::Ul, Tag::Ol})));
      break;
    case Tag::Dd:
    case Tag::Dt: {
      const size_t item = above({Tag::Dd, Tag::Dt});
      if (item > std::max(cell_floor(), nearest(Tag::Dl))) pop_to(item);
      break;
    }
    case Tag::Option:
      if (top() == Tag::Option) pop_to(stack_.size() - 1);
      break;
    case Tag::Optgroup:
      if (top() == Tag::Option) pop_to(stack_.size() - 1);
      if (top() == Tag::Optgroup) pop_to(stack_.size() - 1);
      break;
    case Tag::Tr:
      // A row ends whatever the table still has open: the row before it, an unclosed caption.
      if (const size_t table = nearest(Tag::Table); table != 0) {
        pop_to(row_level(table));
      } else {
        close(Tag::Tr, 0);
      }
      break;
    case Tag::Td:
    case Tag::Th: {
      const size_t table = nearest(Tag::Table);
      if (const size_t row = nearest(Tag::Tr); row > table) {
        pop_to(row + 1);  // what the row has open is the cell before this one
      } else if (table != 0) {
        // A cell directly in a table gets the row a browser would give it.
        pop_to(row_level(table));
        open(append(Tag::Tr), Tag::Tr);
      } else {
        close(Tag::Td, 0);
        close(Tag::Th, 0);
      }
      break;
    }
    case Tag::Tbody:
    case Tag::Caption:
    case Tag::Colgroup:
      if (const size_t table = nearest(Tag::Table); table != 0) pop_to(table + 1);
      break;
    case Tag::A:
      close(Tag::A, cell_floor());  // links do not nest
      break;
    default:
      if (is_heading(tag) && is_heading(top())) pop_to(stack_.size() - 1);
      break;
  }
}

void Builder::start_tag(Tag tag) {
  // The document's own frame carries nothing to render, and pages repeat or omit these freely.
  if (tag == Tag::Html || tag == Tag::Head || tag == Tag::Body) return;
  // A <form> between the rows of a table holds nothing, in a browser too: the rows stay rows.
  if (tag == Tag::Form && (top() == Tag::Table || top() == Tag::Tbody || top() == Tag::Tr)) return;
  close_implied(tag);
  const uint32_t id = append(tag);
  store_attributes(id);
  if (tag == Tag::Base && doc_.base_href.empty()) {
    doc_.base_href = std::string(doc_.attr(doc_.nodes[id], AttrKey::Href));
  }
  if ((props(tag) & kVoid) != 0) return;
  if (tok_.raw()) {
    raw_parent_ = id;
    const bool in_document = nearest(Tag::Svg) == 0 && nearest(Tag::Template) == 0;
    if (tag == Tag::Title && title_node_ == 0 && in_document) title_node_ = id;
    return;
  }
  // "<x/>" means what it says on <svg> and on unknown elements (SVG and MathML content, custom
  // elements). On an HTML element it means nothing, as in a browser.
  if ((tag == Tag::Other || tag == Tag::Svg) && tok_.self_closing()) return;
  open(id, tag);
}

void Builder::end_tag(Tag tag) {
  if (!skipped_.empty() && skipped_.back() == tag) {
    skipped_.pop_back();
    return;
  }
  switch (tag) {
    case Tag::Html:
    case Tag::Head:
    case Tag::Body:
      return;
    case Tag::Br:  // "</br>" is a line break to every browser
      append(Tag::Br);
      return;
    case Tag::Table:
      close(Tag::Table, 0);
      return;
    case Tag::Tr:
    case Tag::Td:
    case Tag::Th:
    case Tag::Tbody:
    case Tag::Caption:
    case Tag::Colgroup:
      close(tag, nearest(Tag::Table));
      return;
    case Tag::Li:
      close(Tag::Li, std::max(cell_floor(), above({Tag::Ul, Tag::Ol})));
      return;
    default:
      break;
  }
  if (is_heading(tag)) {  // any heading end tag closes the open heading, whatever its level
    const size_t heading = above({Tag::H1, Tag::H2, Tag::H3, Tag::H4, Tag::H5, Tag::H6});
    if (heading > cell_floor()) pop_to(heading);
    return;
  }
  close(tag, cell_floor());
}

// The node that follows `n` in document order within `root`, entering n's children only when
// `descend` is set. 0 at the end.
uint32_t next_node(const Doc& doc, uint32_t n, uint32_t root, bool descend) {
  if (descend && doc.nodes[n].first_child != 0) return doc.nodes[n].first_child;
  while (n != root) {
    if (doc.nodes[n].next != 0) return doc.nodes[n].next;
    n = doc.nodes[n].parent;
  }
  return 0;
}

// ---- URLs ---------------------------------------------------------------------------------------

std::string clean_url(std::string_view raw) {
  std::string out;
  out.reserve(raw.size());
  for (const char c : raw) {
    if (c != '\t' && c != '\n' && c != '\r') out += c;
  }
  size_t begin = 0;
  size_t end = out.size();
  while (begin < end && static_cast<unsigned char>(out[begin]) <= ' ') begin++;
  while (end > begin && static_cast<unsigned char>(out[end - 1]) <= ' ') end--;
  return out.substr(begin, end - begin);
}

// Length of the scheme at the start of `url`, without its ":"; 0 when there is none.
size_t scheme_length(std::string_view url) {
  if (url.empty() || !is_alpha(static_cast<unsigned char>(url[0]))) return 0;
  size_t i = 1;
  while (i < url.size() &&
         (is_alnum(static_cast<unsigned char>(url[i])) || url[i] == '+' || url[i] == '-' || url[i] == '.')) {
    i++;
  }
  return i < url.size() && url[i] == ':' ? i : 0;
}

// Links that run code or carry their own payload are not worth showing to a model as links.
bool is_inert(std::string_view url) {
  const std::string_view scheme = url.substr(0, scheme_length(url));
  return iequals(scheme, "javascript") || iequals(scheme, "data") || iequals(scheme, "vbscript");
}

// RFC 3986 section 5.2.4, for a path that starts with "/".
std::string remove_dot_segments(std::string_view path) {
  std::vector<std::string_view> kept;
  bool directory = false;  // the path ended in "." or "..", which name a directory
  size_t i = 0;
  while (i < path.size()) {
    size_t end = path.find('/', i + 1);
    if (end == std::string_view::npos) end = path.size();
    const std::string_view segment = path.substr(i + 1, end - i - 1);
    const bool last = end == path.size();
    if (segment == "." || segment == "..") {
      if (segment == ".." && !kept.empty()) kept.pop_back();
      directory = last;
    } else {
      kept.push_back(segment);
    }
    i = end;
  }
  std::string out;
  for (const std::string_view segment : kept) {
    out += '/';
    out += segment;
  }
  if (directory || out.empty()) out += '/';
  return out;
}

// Write `url` as a Markdown link destination: nothing in it may end the destination early.
void append_destination(std::string& out, std::string_view url) {
  int depth = 0;
  bool balanced = true;
  for (const char c : url) {
    if (c == '(') depth++;
    if (c == ')' && --depth < 0) balanced = false;
  }
  balanced = balanced && depth == 0;
  static constexpr char kHex[] = "0123456789ABCDEF";
  for (const char c : url) {
    const unsigned char b = static_cast<unsigned char>(c);
    const bool paren = c == '(' || c == ')';
    if (b <= ' ' || b == 0x7F || c == '<' || c == '>' || c == '\\' || (paren && !balanced)) {
      out += '%';
      out += kHex[b >> 4];
      out += kHex[b & 0xF];
    } else {
      out += c;
    }
  }
}

// ---- writer -------------------------------------------------------------------------------------

// Takes finished lines. Block quotes and list items put a prefix before every line written while
// they are open; the first line of a list item carries its marker instead of the indent.
class Writer {
 public:
  // Ask for one empty line before the next line. Ignored inside a quote or item that has no
  // line yet: its first block follows the marker directly.
  void request_blank() {
    if (prefixes_.empty() || prefixes_.back().used) blank_ = true;
  }
  // Take the request back, so that list items sit on consecutive lines.
  void tighten() { blank_ = false; }

  void open(std::string first, std::string rest) { prefixes_.push_back({std::move(first), std::move(rest), false}); }
  void close() { prefixes_.pop_back(); }

  // Write one line. An empty `line` is an empty line inside a code block.
  void write_line(std::string_view line) {
    if (any_) {
      out_ += '\n';
      if (blank_) {
        put_prefix(true);
        out_ += '\n';
      }
    }
    put_prefix(line.empty());
    out_ += line;
    blank_ = false;
    any_ = true;
    if (out_.size() > kMaxOutput) throw LimitExceeded{};
  }

  bool empty() const { return !any_; }
  size_t size() const { return out_.size(); }
  size_t depth() const { return prefixes_.size(); }
  std::string take() { return std::move(out_); }

 private:
  struct Prefix {
    std::string first;  // before the first line: "- ", "12. ", "> "
    std::string rest;   // before the others: the same width in spaces, or "> "
    bool used;
  };

  // A line with nothing on it gets only the prefixes of containers that already have a line, and
  // no trailing spaces: ">" inside a quote, nothing inside a list item.
  void put_prefix(bool empty_line) {
    const size_t start = out_.size();
    for (Prefix& p : prefixes_) {
      if (empty_line && !p.used) break;
      out_ += p.used ? p.rest : p.first;
      p.used = p.used || !empty_line;
    }
    while (empty_line && out_.size() > start && out_.back() == ' ') out_.pop_back();
  }

  std::string out_;
  std::vector<Prefix> prefixes_;
  bool blank_ = false;
  bool any_ = false;
};

// ---- inline text --------------------------------------------------------------------------------

enum class Mark : uint8_t { Em, Strong, Del, Link };

// The characters `text` looks at twice. Everything else is copied as it is.
constexpr bool is_special(unsigned char c) {
  switch (c) {
    case '\\': case '`': case '*': case '_': case '[': case ']': case '(': case ':':
    case '<': case '>': case '&': case '#': case '+': case '-': case '=': case '~':
      return true;
    default:
      return false;
  }
}

constexpr bool is_word(unsigned char c) { return is_alnum(c) || c >= 0x80; }

// Would Markdown read the "&" at the start of `s` as a character reference?
bool entity_like(std::string_view s) {
  auto at = [&](size_t i) { return i < s.size() ? static_cast<unsigned char>(s[i]) : 0; };
  size_t i = 1;
  if (at(i) == '#') {
    i++;
    const bool hex = at(i) == 'x' || at(i) == 'X';
    if (hex) i++;
    const size_t first = i;
    while (i - first < 8 && (is_digit(at(i)) || (hex && is_alpha(at(i))))) i++;
    return i > first && at(i) == ';';
  }
  if (!is_alpha(at(i))) return false;
  const size_t first = i;
  while (i - first < 32 && is_alnum(at(i))) i++;
  return at(i) == ';';
}

// Is the rest of `s` from `i` one run of the character at `i`, give or take whitespace?
bool only_run(std::string_view s, size_t i) {
  const char c = s[i];
  while (i < s.size() && s[i] == c) i++;
  while (i < s.size() && is_space(static_cast<unsigned char>(s[i]))) i++;
  return i == s.size();
}

// Builds one run of inline Markdown: a paragraph, a heading or a table row. Whitespace is
// collapsed as it arrives. Emphasis and link markers are written lazily, around the first and
// after the last visible character inside them, so whitespace at the edge of an element ends up
// outside the markers and an element with nothing in it leaves no trace. Markers still open when
// a run ends are closed, and opened again in the next run.
class Inline {
 public:
  void text(std::string_view s);
  // Finished Markdown that counts as visible content: an image, a code span.
  void atom(std::string_view markup);
  // Markup between pieces of content (the bars of a table row). Whitespace around it is dropped.
  void glue(std::string_view markup);
  void soft_break() { space_ = true; }
  void hard_break();
  // Returns false, and does nothing, when the same kind of mark is already open.
  bool open(Mark mark, std::string destination = {});
  void close();
  // End a table cell that began at `from`: escape its bars. False when the cell has no content.
  bool end_cell(size_t from);
  // What follows is not at the start of a line, so "#", "-", "1." and the like mean nothing.
  void inline_only() { line_start_ = false; }
  size_t size() const { return buf_.size(); }
  std::string take();

 private:
  struct Format {
    Mark mark;
    bool written;
    std::string destination;
  };
  struct Closed {
    Mark mark;
    size_t size;  // bytes of its closing marker
  };

  void begin_visible();
  void suspend();
  void write_close(const Format& f);
  size_t put_number(std::string_view s, size_t i);
  size_t put_special(std::string_view s, size_t i);
  void new_line() {
    space_ = false;
    seg_start_ = line_start_ = true;
    in_label_ = false;
    label_end_ = kNone;
    last_ = 0;
    closed_.clear();
  }

  std::string buf_;
  std::vector<Format> formats_;  // open marks, outermost first; at most one of each kind
  std::vector<Closed> closed_;   // the closing markers buf_ ends with right now, in writing order
  bool space_ = false;           // whitespace seen and not yet written
  bool seg_start_ = true;        // nothing visible yet in this piece: pending whitespace is dropped
  bool line_start_ = true;       // the next character starts an output line
  bool in_link_ = false;         // inside link text that has been opened
  bool in_label_ = false;        // the line began with "[" and its "]" has not come yet
  size_t label_end_ = kNone;     // just past that "]": a ":" here would define a link reference
  unsigned char last_ = 0;       // the last byte written; 0 at the start of a line
};

void Inline::begin_visible() {
  if (space_ && !seg_start_) {
    buf_ += ' ';
    last_ = ' ';
    closed_.clear();
  }
  space_ = false;
  seg_start_ = false;
  for (Format& f : formats_) {
    if (f.written) continue;
    f.written = true;
    line_start_ = false;
    if (f.mark != Mark::Link && !closed_.empty() && closed_.back().mark == f.mark) {
      // The same mark ended right here ("<b>a</b><b>b</b>"). Carry on inside it: "**a****b**"
      // is not strong text to a Markdown parser, "**ab**" is.
      buf_.resize(buf_.size() - closed_.back().size);
      closed_.pop_back();
      last_ = static_cast<unsigned char>(buf_.back());
      continue;
    }
    closed_.clear();
    const std::string_view marker =
        f.mark == Mark::Em ? "*" : f.mark == Mark::Strong ? "**" : f.mark == Mark::Del ? "~~" : "[";
    buf_ += marker;
    last_ = static_cast<unsigned char>(marker.back());
    if (f.mark == Mark::Link) in_link_ = true;
  }
  closed_.clear();
}

void Inline::write_close(const Format& f) {
  const size_t before = buf_.size();
  switch (f.mark) {
    case Mark::Em: buf_ += "*"; break;
    case Mark::Strong: buf_ += "**"; break;
    case Mark::Del: buf_ += "~~"; break;
    case Mark::Link:
      buf_ += "](";
      buf_ += f.destination;
      buf_ += ')';
      in_link_ = false;
      break;
  }
  closed_.push_back({f.mark, buf_.size() - before});
  last_ = static_cast<unsigned char>(buf_.back());
  if (buf_.size() > kMaxOutput) throw LimitExceeded{};
}

// Close every written mark, innermost first, leaving them to be written again when content comes.
void Inline::suspend() {
  for (auto f = formats_.rbegin(); f != formats_.rend(); ++f) {
    if (!f->written) continue;
    write_close(*f);
    f->written = false;
  }
}

bool Inline::open(Mark mark, std::string destination) {
  for (const Format& f : formats_) {
    if (f.mark == mark) return false;
  }
  formats_.push_back({mark, false, std::move(destination)});
  return true;
}

void Inline::close() {
  if (formats_.back().written) write_close(formats_.back());
  formats_.pop_back();
}

void Inline::atom(std::string_view markup) {
  begin_visible();
  buf_ += markup;
  last_ = static_cast<unsigned char>(markup.back());
  line_start_ = false;
  if (buf_.size() > kMaxOutput) throw LimitExceeded{};
}

void Inline::glue(std::string_view markup) {
  suspend();
  buf_ += markup;
  new_line();
  line_start_ = false;
  last_ = static_cast<unsigned char>(markup.back());
}

void Inline::hard_break() {
  suspend();
  while (!buf_.empty() && buf_.back() == ' ') buf_.pop_back();
  buf_ += '\n';
  new_line();
}

bool Inline::end_cell(size_t from) {
  suspend();
  const std::string_view cell = std::string_view(buf_).substr(from);
  if (is_blank(cell)) {
    buf_.resize(from);
    return false;
  }
  if (cell.find('|') != std::string_view::npos) {
    std::string escaped;
    for (const char c : cell) {
      if (c == '|') escaped += '\\';
      escaped += c;
    }
    buf_.replace(from, std::string::npos, escaped);
  }
  return true;
}

std::string Inline::take() {
  suspend();
  while (!buf_.empty() && buf_.back() == ' ') buf_.pop_back();
  std::string out = std::move(buf_);
  buf_.clear();
  new_line();
  return out;
}

void Inline::text(std::string_view s) {
  size_t i = 0;
  while (i < s.size()) {
    const unsigned char c = static_cast<unsigned char>(s[i]);
    if (is_space(c)) {
      space_ = true;
      i++;
      continue;
    }
    begin_visible();
    if (line_start_ && is_digit(c)) {
      i = put_number(s, i);
    } else if (is_special(c)) {
      i = put_special(s, i);
    } else {
      size_t end = i + 1;
      while (end < s.size() && !is_space(static_cast<unsigned char>(s[end])) &&
             !is_special(static_cast<unsigned char>(s[end]))) {
        end++;
      }
      buf_.append(s, i, end - i);
      last_ = static_cast<unsigned char>(s[end - 1]);
      line_start_ = false;
      i = end;
    }
  }
}

// Digits at the start of a line: "1." or "1)" before a space would start an ordered list.
size_t Inline::put_number(std::string_view s, size_t i) {
  size_t end = i;
  while (end < s.size() && is_digit(static_cast<unsigned char>(s[end]))) end++;
  buf_.append(s, i, end - i);
  const bool delimiter = end < s.size() && (s[end] == '.' || s[end] == ')');
  if (delimiter && end - i <= 9 && (end + 1 == s.size() || is_space(static_cast<unsigned char>(s[end + 1])))) {
    buf_ += '\\';
    buf_ += s[end];
    end++;
  }
  last_ = static_cast<unsigned char>(buf_.back());
  line_start_ = false;
  return end;
}

// One character Markdown might read as markup: escape it where it would be, and only there. The
// end of `s` is not the end of the text, so what follows it is unknown and assumed to be the
// worst case.
size_t Inline::put_special(std::string_view s, size_t i) {
  const char c = s[i];
  const bool more = i + 1 < s.size();
  const unsigned char next = more ? static_cast<unsigned char>(s[i + 1]) : 0;
  const bool gap = more && is_space(next);
  bool escape = false;
  switch (c) {
    case '\\': escape = !more || is_punct(next); break;
    case '`': escape = true; break;
    case '*': escape = line_start_ || last_ != ' ' || !gap; break;
    case '_': escape = !(is_word(last_) && more && is_word(next)); break;
    case '[':
      escape = in_link_;
      in_label_ = in_label_ || line_start_;
      break;
    case ']':
      escape = in_link_;
      if (in_label_) label_end_ = buf_.size() + (escape ? 2 : 1);
      in_label_ = false;
      break;
    case '(': escape = last_ == ']'; break;
    case ':': escape = buf_.size() == label_end_; break;
    case '<': escape = !more || is_alpha(next) || next == '/' || next == '!' || next == '?'; break;
    case '>': escape = line_start_; break;
    case '&': escape = entity_like(s.substr(i)); break;
    case '#': escape = line_start_ && (!more || gap || next == '#'); break;
    case '+': escape = line_start_ && (!more || gap); break;
    case '-': escape = line_start_ && (!more || gap || only_run(s, i)); break;
    case '=': escape = line_start_ && only_run(s, i); break;
    case '~': escape = next == '~' || last_ == '~'; break;
    default: break;
  }
  if (escape) buf_ += '\\';
  buf_ += c;
  last_ = static_cast<unsigned char>(c);
  line_start_ = false;
  return i + 1;
}

// ---- renderer -----------------------------------------------------------------------------------

std::string code_span(std::string_view text) {
  const std::string fence(longest_run(text, '`') + 1, '`');
  // A space on each side keeps a backtick at the edge of the code apart from the fence.
  const std::string_view pad = text.front() == '`' || text.back() == '`' ? " " : "";
  std::string out = fence;
  out += pad;
  out += text;
  out += pad;
  out += fence;
  return out;
}

// The lines of a code block: trailing whitespace cut, empty lines at both ends removed, and never
// more than two empty lines in a row.
std::vector<std::string_view> code_lines(std::string_view code) {
  std::vector<std::string_view> lines;
  size_t empty_run = 0;
  size_t pos = 0;
  while (pos <= code.size()) {
    size_t end = code.find('\n', pos);
    if (end == std::string_view::npos) end = code.size();
    std::string_view line = rtrim(code.substr(pos, end - pos));
    if (is_blank(line)) line = {};
    empty_run = line.empty() ? empty_run + 1 : 0;
    if (!line.empty() || (!lines.empty() && empty_run <= 2)) lines.push_back(line);
    pos = end + 1;
  }
  while (!lines.empty() && lines.back().empty()) lines.pop_back();
  return lines;
}

// The "x" of a class "language-x" or "lang-x", when it looks like a language name.
std::string_view language_of(std::string_view classes) {
  size_t i = 0;
  while (i < classes.size()) {
    while (i < classes.size() && is_space(static_cast<unsigned char>(classes[i]))) i++;
    size_t end = i;
    while (end < classes.size() && !is_space(static_cast<unsigned char>(classes[end]))) end++;
    const std::string_view word = classes.substr(i, end - i);
    for (const std::string_view prefix : {std::string_view("language-"), std::string_view("lang-")}) {
      if (!word.starts_with(prefix)) continue;
      const std::string_view name = word.substr(prefix.size());
      const bool plain = std::all_of(name.begin(), name.end(), [](char c) {
        return is_alnum(static_cast<unsigned char>(c)) || c == '+' || c == '-' || c == '#' || c == '.' || c == '_';
      });
      if (!name.empty() && name.size() <= 32 && plain) return name;
    }
    i = end;
  }
  return {};
}

// Elements that only group other content, so what is inside them is still at the top level.
constexpr bool is_wrapper(Tag tag) {
  return tag == Tag::Div || tag == Tag::Form || tag == Tag::Other || tag == Tag::A || tag == Tag::Em ||
         tag == Tag::Strong || tag == Tag::Del;
}

// What a pipe table cannot hold.
constexpr bool breaks_cell(Tag tag) {
  return tag == Tag::Table || tag == Tag::Ul || tag == Tag::Ol || tag == Tag::Dl || tag == Tag::Pre ||
         tag == Tag::Blockquote || tag == Tag::Hr || is_heading(tag);
}

// Which columns of the rows to come are taken by cells that span rows. The check that decides
// whether a table can be a pipe table and the code that writes it both step through the rows
// with this, so they always agree on where each cell lands.
class RowSpans {
 public:
  void clear() { left_.clear(); }
  // The column the next cell of the row starts in, at or after `col`. Every spanning cell passed
  // over has one row less to cover.
  size_t skip(size_t col) {
    while (col < left_.size() && left_[col] > 0) left_[col++]--;
    return col;
  }
  // A cell at `col`, `width` columns wide, covering `rows` rows.
  void place(size_t col, size_t width, uint32_t rows) {
    if (rows < 2) return;
    if (left_.size() < col + width) left_.resize(col + width);
    for (size_t k = col; k < col + width; k++) left_[k] = rows - 1;
  }
  // End a row whose own cells reached `col`. Returns its width with the spanning cells after them.
  size_t finish(size_t col) {
    size_t width = col;
    for (size_t k = col; k < left_.size(); k++) {
      if (left_[k] == 0) continue;
      left_[k]--;
      width = k + 1;
    }
    return width;
  }

 private:
  std::vector<uint32_t> left_;  // per column: rows below the current one still covered
};

// Walks the tree once, without recursion: enter() on the way down, leave() on the way up, with a
// frame per open element for what leave() has to finish.
class Renderer {
 public:
  Renderer(const Doc& doc, const BaseUrl& base, bool drop_chrome)
      : doc_(doc), base_(base), drop_chrome_(drop_chrome) {}

  // Render the children of `root` as blocks.
  void render(uint32_t root);
  std::string finish() { return writer_.take(); }
  // Plain text of the heading the output starts with, or empty.
  const std::string& leading_heading() const { return leading_heading_; }

 private:
  enum class Effect : uint8_t { None, Block, FlatBlock, Heading, Mark, List, Item, Quote, Table, Row, Cell };

  struct Frame {
    uint32_t node = 0;
    Effect effect = Effect::None;
    bool nested = false;   // counted in nested_
    bool ordered = false;  // List
    bool emitted = false;  // List: one of its items has written something
    uint32_t count = 0;    // Heading: level. List: next number. Table: columns. Row: cells so far.
                           // Cell: columns it spans.
    uint32_t rows = 0;     // Table: rows written
    size_t mark = 0;       // Item: bytes written before it. Cell: where its text starts.
                           // Table: the table that was current before it.
  };

  bool enter(uint32_t id);
  void leave();
  uint32_t after(uint32_t n, uint32_t root);

  void enter_block(Frame& f);
  void enter_mark(Frame& f, Mark mark);
  void enter_link(Frame& f, const Node& n);
  void enter_heading(Frame& f, uint32_t level);
  void enter_list(Frame& f, const Node& n);
  void enter_item(Frame& f);
  void enter_quote(Frame& f);
  void enter_table(Frame& f);
  void enter_row(Frame& f, const Node& n);
  void enter_cell(Frame& f, const Node& n);
  void leave_heading(const Frame& f);
  void leave_item(const Frame& f);
  void leave_row(const Frame& f);
  void leave_cell(const Frame& f);

  void line_break();
  void rule();
  void image(const Node& n);
  void inline_code(uint32_t id);
  void code_block(uint32_t id);
  std::string_view language(uint32_t pre) const;

  void flush_para();
  void boundary() {
    flush_para();
    writer_.request_blank();
  }
  std::string subtree_text(uint32_t root, bool preformatted) const;
  uint32_t data_columns(uint32_t table) const;
  bool row_fits(uint32_t row, size_t* columns, RowSpans* spans) const;
  bool holds_block(uint32_t cell) const;
  bool ignorable(const Node& n) const {
    return n.tag == Tag::Text ? is_blank(doc_.text_of(n)) : (props(n.tag) & kDrop) != 0;
  }
  // colspan or rowspan, within the bounds HTML sets for them.
  uint32_t span(const Node& cell, AttrKey key) const {
    const int64_t value = parse_uint(collapse(doc_.attr(cell, key)));
    return static_cast<uint32_t>(std::clamp<int64_t>(value, 1, key == AttrKey::Colspan ? 1000 : 65534));
  }
  bool indent_full() const { return flat_ != 0 || writer_.depth() >= kMaxIndent; }

  const Doc& doc_;
  const BaseUrl& base_;
  const bool drop_chrome_;
  Writer writer_;
  Inline inline_;
  std::vector<Frame> frames_;
  RowSpans spans_;  // of the pipe table being written
  std::string leading_heading_;
  size_t table_ = kNone;  // frame of the innermost table being written as a pipe table
  uint32_t row_ = 0;      // the row of that table being written
  uint32_t flat_ = 0;     // inside a heading or a table row: everything stays on one line
  uint32_t nested_ = 0;   // open elements that are not plain wrappers
};

void Renderer::render(uint32_t root) {
  uint32_t n = doc_.nodes[root].first_child;
  while (n != 0) {
    if (enter(n)) {
      if (const uint32_t child = doc_.nodes[n].first_child; child != 0) {
        n = child;
        continue;
      }
      leave();
    }
    n = after(n, root);
  }
  boundary();
}

// The node that comes once `n` and everything in it is done, leaving each element that ends on
// the way. 0 at the end of `root`.
uint32_t Renderer::after(uint32_t n, uint32_t root) {
  while (doc_.nodes[n].next == 0) {
    n = doc_.nodes[n].parent;
    if (n == root) return 0;
    leave();
  }
  return doc_.nodes[n].next;
}

// Start an element. Returns true when a frame was pushed and its children should be visited.
bool Renderer::enter(uint32_t id) {
  const Node& n = doc_.nodes[id];
  if (n.tag == Tag::Text) {
    inline_.text(doc_.text_of(n));
    return false;
  }
  if ((props(n.tag) & kDrop) != 0) return false;
  Frame f;
  f.node = id;
  switch (n.tag) {
    case Tag::Br: line_break(); return false;
    case Tag::Hr: rule(); return false;
    case Tag::Img: image(n); return false;
    case Tag::Code: inline_code(id); return false;
    case Tag::Pre: code_block(id); return false;
    case Tag::Em: enter_mark(f, Mark::Em); break;
    case Tag::Strong: enter_mark(f, Mark::Strong); break;
    case Tag::Del: enter_mark(f, Mark::Del); break;
    case Tag::A: enter_link(f, n); break;
    case Tag::Ul:
    case Tag::Ol: enter_list(f, n); break;
    case Tag::Li: enter_item(f); break;
    case Tag::Blockquote: enter_quote(f); break;
    case Tag::Table: enter_table(f); break;
    case Tag::Tr: enter_row(f, n); break;
    case Tag::Td:
    case Tag::Th: enter_cell(f, n); break;
    case Tag::Nav:
    case Tag::Header:
    case Tag::Footer:
    case Tag::Aside:
      if (drop_chrome_ && nested_ == 0) return false;
      enter_block(f);
      break;
    case Tag::Other:
    case Tag::Tbody: break;  // nothing of their own: their children carry the structure
    default:
      if (is_heading(n.tag)) {
        enter_heading(f, static_cast<uint32_t>(n.tag) - static_cast<uint32_t>(Tag::H1) + 1);
      } else {
        enter_block(f);
      }
      break;
  }
  if (!is_wrapper(n.tag)) {
    f.nested = true;
    nested_++;
  }
  frames_.push_back(f);
  return true;
}

void Renderer::leave() {
  const Frame f = frames_.back();
  frames_.pop_back();
  if (f.nested) nested_--;
  switch (f.effect) {
    case Effect::None: break;
    case Effect::Block:
    case Effect::List: boundary(); break;
    case Effect::FlatBlock: inline_.soft_break(); break;
    case Effect::Heading: leave_heading(f); break;
    case Effect::Mark: inline_.close(); break;
    case Effect::Item: leave_item(f); break;
    case Effect::Quote:
      flush_para();
      writer_.close();
      writer_.request_blank();
      break;
    case Effect::Table:
      table_ = f.mark;
      boundary();
      break;
    case Effect::Row: leave_row(f); break;
    case Effect::Cell: leave_cell(f); break;
  }
}

// A block that has no markup of its own. On a single line it can only be a gap.
void Renderer::enter_block(Frame& f) {
  if (flat_ != 0) {
    inline_.soft_break();
    f.effect = Effect::FlatBlock;
  } else {
    boundary();
    f.effect = Effect::Block;
  }
}

void Renderer::enter_mark(Frame& f, Mark mark) {
  if (inline_.open(mark)) f.effect = Effect::Mark;
}

void Renderer::enter_link(Frame& f, const Node& n) {
  bool has_href = false;
  const std::string_view href = doc_.attr(n, AttrKey::Href, &has_href);
  if (!has_href) return;
  const std::string url = resolve_url(base_, href);
  if (url.empty() || is_inert(url)) return;
  std::string destination;
  append_destination(destination, url);
  if (inline_.open(Mark::Link, std::move(destination))) f.effect = Effect::Mark;
}

void Renderer::enter_heading(Frame& f, uint32_t level) {
  if (flat_ != 0) {
    enter_block(f);
    return;
  }
  boundary();
  flat_++;
  inline_.inline_only();
  f.effect = Effect::Heading;
  f.count = level;
}

void Renderer::leave_heading(const Frame& f) {
  const std::string text = inline_.take();
  flat_--;
  if (!is_blank(text)) {
    const bool leading = writer_.empty() && writer_.depth() == 0;
    std::string line(f.count, '#');
    line += ' ';
    line += text;
    writer_.write_line(line);
    if (leading) leading_heading_ = collapse(subtree_text(f.node, false));
  }
  writer_.request_blank();
}

void Renderer::enter_list(Frame& f, const Node& n) {
  if (indent_full()) {
    enter_block(f);
    return;
  }
  flush_para();
  // A list straight inside an item follows the item's text without an empty line.
  if (doc_.nodes[n.parent].tag != Tag::Li) writer_.request_blank();
  f.effect = Effect::List;
  f.ordered = n.tag == Tag::Ol;
  const int64_t start = parse_uint(collapse(doc_.attr(n, AttrKey::Start)));
  f.count = start < 0 ? 1 : static_cast<uint32_t>(start);
}

void Renderer::enter_item(Frame& f) {
  if (indent_full()) {
    enter_block(f);
    return;
  }
  flush_para();
  std::string marker = "- ";
  if (!frames_.empty() && frames_.back().effect == Effect::List) {
    Frame& list = frames_.back();
    if (list.emitted) writer_.tighten();
    if (list.ordered) {
      marker = std::to_string(list.count) + ". ";
      if (list.count < 999'999'999) list.count++;  // the longest number Markdown takes as a marker
    }
  } else {
    writer_.request_blank();  // an item with no list around it stands on its own
  }
  std::string indent(marker.size(), ' ');
  writer_.open(std::move(marker), std::move(indent));
  f.effect = Effect::Item;
  f.mark = writer_.size();
}

void Renderer::leave_item(const Frame& f) {
  flush_para();
  writer_.close();
  const bool wrote = writer_.size() != f.mark;
  if (wrote && !frames_.empty() && frames_.back().effect == Effect::List) frames_.back().emitted = true;
}

void Renderer::enter_quote(Frame& f) {
  if (indent_full()) {
    enter_block(f);
    return;
  }
  boundary();
  writer_.open("> ", "> ");
  f.effect = Effect::Quote;
}

void Renderer::enter_table(Frame& f) {
  const uint32_t columns = flat_ != 0 ? 0 : data_columns(f.node);
  if (columns == 0) {
    enter_block(f);
    return;
  }
  boundary();
  spans_.clear();
  f.effect = Effect::Table;
  f.count = columns;
  f.mark = table_;
  table_ = frames_.size();  // where enter() is about to push this frame
}

void Renderer::enter_row(Frame& f, const Node& n) {
  bool ours = false;
  if (table_ != kNone) {
    const uint32_t table = frames_[table_].node;
    const Node& parent = doc_.nodes[n.parent];
    ours = n.parent == table || (parent.tag == Tag::Tbody && parent.parent == table);
  }
  if (!ours) {
    enter_block(f);
    return;
  }
  flush_para();
  flat_++;
  inline_.glue("|");
  row_ = f.node;
  f.effect = Effect::Row;
}

void Renderer::leave_row(const Frame& f) {
  Frame& table = frames_[table_];
  flat_--;
  row_ = 0;
  if (f.count == 0) {  // a row without cells is not a row
    inline_.take();
    return;
  }
  // Empty cells for what a cell above still covers and, in the header, up to the full width.
  const bool header = table.rows == 0;
  size_t width = spans_.finish(f.count);
  if (header) width = table.count;
  for (size_t i = f.count; i < width; i++) inline_.glue(" |");
  writer_.write_line(inline_.take());
  if (header) {
    std::string separator = "|";
    for (uint32_t i = 0; i < table.count; i++) separator += " --- |";
    writer_.write_line(separator);
  }
  table.rows++;
}

void Renderer::enter_cell(Frame& f, const Node& n) {
  if (row_ == 0 || n.parent != row_) {
    enter_block(f);
    return;
  }
  Frame& row = frames_.back();
  const size_t column = spans_.skip(row.count);
  for (size_t i = row.count; i < column; i++) inline_.glue(" |");  // covered by a cell above
  row.count = static_cast<uint32_t>(column);
  f.count = span(n, AttrKey::Colspan);
  spans_.place(column, f.count, span(n, AttrKey::Rowspan));
  inline_.glue(" ");
  f.effect = Effect::Cell;
  f.mark = inline_.size();
}

void Renderer::leave_cell(const Frame& f) {
  const bool filled = inline_.end_cell(f.mark);
  inline_.glue(filled ? " |" : "|");
  for (uint32_t i = 1; i < f.count; i++) inline_.glue(" |");
  frames_.back().count += f.count;  // the row
}

void Renderer::line_break() {
  if (flat_ != 0) {
    inline_.soft_break();
  } else {
    inline_.hard_break();
  }
}

void Renderer::rule() {
  if (flat_ != 0) {
    inline_.soft_break();
    return;
  }
  boundary();
  writer_.write_line("---");
  writer_.request_blank();
}

void Renderer::image(const Node& n) {
  const std::string_view src = doc_.attr(n, AttrKey::Src);
  const std::string alt = collapse(doc_.attr(n, AttrKey::Alt));
  const std::string url = is_blank(src) ? std::string() : resolve_url(base_, src);
  if (url.empty() || is_inert(url)) {
    // Nothing to point at: the description is all there is. An image is a thing of its own, so
    // its description does not run into the words on either side.
    if (alt.empty()) return;
    inline_.soft_break();
    inline_.text(alt);
    inline_.soft_break();
    return;
  }
  std::string markup = "![";
  for (const char c : alt) {
    if (c == '[' || c == ']' || c == '\\') markup += '\\';
    markup += c;
  }
  markup += "](";
  append_destination(markup, url);
  markup += ')';
  inline_.atom(markup);
}

void Renderer::inline_code(uint32_t id) {
  const std::string text = collapse(subtree_text(id, false));
  if (!text.empty()) inline_.atom(code_span(text));
}

void Renderer::code_block(uint32_t id) {
  const std::string code = subtree_text(id, true);
  if (flat_ != 0) {  // no room for a block on a single line
    const std::string text = collapse(code);
    if (!text.empty()) inline_.atom(code_span(text));
    return;
  }
  boundary();
  const std::vector<std::string_view> lines = code_lines(code);
  if (lines.empty()) return;
  const std::string fence(std::max<size_t>(3, longest_run(code, '`') + 1), '`');
  std::string opening = fence;
  opening += language(id);
  writer_.write_line(opening);
  for (const std::string_view line : lines) writer_.write_line(line);
  writer_.write_line(fence);
  writer_.request_blank();
}

// The language named by the class of a <pre>, or of the <code> that is the first thing in it.
std::string_view Renderer::language(uint32_t pre) const {
  const std::string_view own = language_of(doc_.attr(doc_.nodes[pre], AttrKey::Class));
  if (!own.empty()) return own;
  for (uint32_t c = doc_.nodes[pre].first_child; c != 0; c = doc_.nodes[c].next) {
    const Node& child = doc_.nodes[c];
    if (child.tag == Tag::Code) return language_of(doc_.attr(child, AttrKey::Class));
    if (!ignorable(child)) break;
  }
  return {};
}

// Write the inline run gathered so far as a paragraph. An empty line in it (two line breaks in a
// row) splits it in two.
void Renderer::flush_para() {
  if (flat_ != 0) return;
  const std::string text = inline_.take();
  bool gap = false;
  bool wrote = false;
  size_t pos = 0;
  while (pos < text.size()) {
    size_t end = text.find('\n', pos);
    if (end == std::string::npos) end = text.size();
    const std::string_view line = rtrim(std::string_view(text).substr(pos, end - pos));
    if (is_blank(line)) {
      gap = true;
    } else {
      if (gap && wrote) writer_.request_blank();
      writer_.write_line(line);
      gap = false;
      wrote = true;
    }
    pos = end + 1;
  }
}

// The text inside `root`, without markup. Preformatted keeps whitespace and puts each block on
// a line of its own (highlighters wrap code lines in <div> or <tr>); otherwise blocks and line
// breaks are just gaps.
std::string Renderer::subtree_text(uint32_t root, bool preformatted) const {
  std::string out;
  auto gap = [&] {
    if (!preformatted) {
      out += ' ';
    } else if (!out.empty() && out.back() != '\n') {
      out += '\n';
    }
  };
  uint32_t n = doc_.nodes[root].first_child;
  while (n != 0) {
    const Node& node = doc_.nodes[n];
    const uint8_t p = props(node.tag);
    bool descend = false;
    if (node.tag == Tag::Text) {
      out += doc_.text_of(node);
    } else if (node.tag == Tag::Br) {
      out += preformatted ? '\n' : ' ';
    } else if ((p & kDrop) == 0) {
      if ((p & kBlock) != 0) gap();
      descend = node.first_child != 0;
    }
    if (descend) {
      n = node.first_child;
      continue;
    }
    while (doc_.nodes[n].next == 0) {
      n = doc_.nodes[n].parent;
      if (n == root) return out;
      if ((props(doc_.nodes[n].tag) & kBlock) != 0) gap();
    }
    n = doc_.nodes[n].next;
  }
  return out;
}

// The number of columns when `table` can be written as a pipe table, 0 when it cannot: it has
// fewer than two columns or too many, something other than rows and cells sits in it, or a cell
// holds a block. Each table looks at its own cells only until the first block, so nested layout
// tables do not make this quadratic.
uint32_t Renderer::data_columns(uint32_t table) const {
  size_t columns = 0;
  RowSpans spans;
  for (uint32_t c = doc_.nodes[table].first_child; c != 0; c = doc_.nodes[c].next) {
    const Node& child = doc_.nodes[c];
    if (child.tag == Tag::Tr) {
      if (!row_fits(c, &columns, &spans)) return 0;
    } else if (child.tag == Tag::Tbody) {
      for (uint32_t r = child.first_child; r != 0; r = doc_.nodes[r].next) {
        const Node& row = doc_.nodes[r];
        if (row.tag == Tag::Tr ? !row_fits(r, &columns, &spans) : !ignorable(row)) return 0;
      }
    } else if (child.tag != Tag::Caption && !ignorable(child)) {
      return 0;
    }
  }
  return columns >= 2 ? static_cast<uint32_t>(columns) : 0;
}

bool Renderer::row_fits(uint32_t row, size_t* columns, RowSpans* spans) const {
  size_t column = 0;
  bool any = false;
  for (uint32_t c = doc_.nodes[row].first_child; c != 0; c = doc_.nodes[c].next) {
    const Node& child = doc_.nodes[c];
    if (child.tag == Tag::Td || child.tag == Tag::Th) {
      column = spans->skip(column);
      const size_t width = span(child, AttrKey::Colspan);
      if (column + width > kMaxColumns || holds_block(c)) return false;
      spans->place(column, width, span(child, AttrKey::Rowspan));
      column += width;
      any = true;
    } else if (!ignorable(child)) {
      return false;
    }
  }
  if (any) *columns = std::max(*columns, spans->finish(column));
  return true;
}

bool Renderer::holds_block(uint32_t cell) const {
  uint32_t n = doc_.nodes[cell].first_child;
  while (n != 0) {
    const Tag tag = doc_.nodes[n].tag;
    if (breaks_cell(tag)) return true;
    n = next_node(doc_, n, cell, (props(tag) & kDrop) == 0);
  }
  return false;
}

// ---- the whole conversion -----------------------------------------------------------------------

// The parts of the document to render: the first <main>, else every outermost <article>, else
// nothing, which means everything.
std::vector<uint32_t> content_roots(const Doc& doc) {
  std::vector<uint32_t> articles;
  uint32_t n = doc.nodes[0].first_child;
  while (n != 0) {
    const Tag tag = doc.nodes[n].tag;
    if (tag == Tag::Main) return {n};
    if (tag == Tag::Article) articles.push_back(n);
    n = next_node(doc, n, 0, tag != Tag::Article && (props(tag) & kDrop) == 0);
  }
  return articles;
}

// The URL links are resolved against: the caller's, moved by the document's <base href>.
BaseUrl document_base(const Doc& doc, std::string_view base_url) {
  BaseUrl base = parse_base(base_url);
  if (is_blank(doc.base_href)) return base;
  BaseUrl moved = parse_base(resolve_url(base, doc.base_href));
  return moved.usable ? moved : base;
}

std::string render_document(const Doc& doc, const BaseUrl& base, const std::vector<uint32_t>& roots,
                            std::string* leading_heading) {
  Renderer renderer(doc, base, roots.empty());
  if (roots.empty()) renderer.render(0);
  for (const uint32_t root : roots) renderer.render(root);
  *leading_heading = renderer.leading_heading();
  return renderer.finish();
}

}  // namespace

std::string_view Doc::attr(const Node& node, AttrKey key, bool* found) const {
  for (uint32_t i = 0; node.tag != Tag::Text && i < node.len; i++) {
    const Attr& a = attrs[node.off + i];
    if (a.key != key) continue;
    if (found != nullptr) *found = true;
    return std::string_view(text).substr(a.off, a.len);
  }
  if (found != nullptr) *found = false;
  return {};
}

Doc parse(std::string_view html, size_t max_nodes) {
  constexpr std::string_view kByteOrderMark = "\xEF\xBB\xBF";
  if (html.starts_with(kByteOrderMark)) html.remove_prefix(kByteOrderMark.size());
  Doc doc;
  Builder(html, doc, max_nodes).run();
  return doc;
}

BaseUrl parse_base(std::string_view url) {
  BaseUrl base;
  const std::string cleaned = clean_url(url);
  const size_t scheme = scheme_length(cleaned);
  if (scheme == 0) return base;
  base.scheme = cleaned.substr(0, scheme);
  std::string_view rest = std::string_view(cleaned).substr(scheme + 1);
  rest = rest.substr(0, rest.find('#'));
  if (rest.starts_with("//")) {
    const size_t end = std::min(rest.find_first_of("/?", 2), rest.size());
    base.has_authority = true;
    base.authority = rest.substr(2, end - 2);
    rest = rest.substr(end);
  }
  const size_t query = std::min(rest.find('?'), rest.size());
  base.path = rest.substr(0, query);
  base.query = rest.substr(query);
  base.usable = base.has_authority || base.path.starts_with('/');
  return base;
}

std::string resolve_url(const BaseUrl& base, std::string_view ref) {
  const std::string cleaned = clean_url(ref);
  if (scheme_length(cleaned) != 0 || !base.usable) return cleaned;
  if (cleaned.starts_with("//")) return base.scheme + ":" + cleaned;
  std::string out = base.scheme + ":";
  if (base.has_authority) out += "//" + base.authority;
  const size_t cut = std::min(cleaned.find_first_of("?#"), cleaned.size());
  const std::string_view path = std::string_view(cleaned).substr(0, cut);
  const std::string_view tail = std::string_view(cleaned).substr(cut);
  if (path.empty()) {
    // The same document: its path, and its query unless the reference brings one.
    out += base.path;
    if (!tail.starts_with('?')) out += base.query;
  } else if (path.front() == '/') {
    out += remove_dot_segments(path);
  } else {
    std::string merged = base.path.substr(0, base.path.rfind('/') + 1);
    if (merged.empty()) merged = "/";
    merged += path;
    out += remove_dot_segments(merged);
  }
  out += tail;
  return out;
}

std::string to_markdown(std::string_view html, std::string_view base_url) {
  const Doc doc = parse(html);
  const BaseUrl base = document_base(doc, base_url);
  const std::vector<uint32_t> roots = content_roots(doc);
  std::string heading;
  std::string body = render_document(doc, base, roots, &heading);
  if (body.empty() && !roots.empty()) body = render_document(doc, base, {}, &heading);

  std::string out;
  const std::string title = collapse(doc.title);
  if (!is_blank(title) && title != heading) {
    Inline line;
    line.inline_only();
    line.text(title);
    out = "# " + line.take();
    if (!body.empty()) out += "\n\n";
  }
  out += body;
  if (!out.empty()) out += '\n';
  if (out.size() > kMaxOutput) throw LimitExceeded{};
  return out;
}

}  // namespace rce::html

extern "C" rce_status rce_html_to_markdown(const uint8_t* html, size_t html_len, const char* base_url,
                                           rce_buf* out) {
  if (out == nullptr) return RCE_E_INVAL;
  *out = rce_buf{nullptr, 0, 0};
  if (html == nullptr && html_len != 0) return RCE_E_INVAL;
  if (html_len > rce::html::kMaxInput) return RCE_E_LIMIT;
  return rce::guard(nullptr, [&]() -> rce_status {
    try {
      // The base URL ends up inside link destinations, so it gets the cleaning all text gets.
      std::string base;
      if (base_url != nullptr) rce::html::append_clean(base, base_url);
      const std::string_view in(html_len != 0 ? reinterpret_cast<const char*>(html) : "", html_len);
      return rce::to_buf(rce::html::to_markdown(in, base), out);
    } catch (const rce::html::LimitExceeded&) {
      return RCE_E_LIMIT;
    }
  });
}
