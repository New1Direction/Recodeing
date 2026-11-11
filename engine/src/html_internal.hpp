// Internals of the HTML to Markdown converter, shared by html.cpp, html_entities.cpp and the
// tests. Not part of the public ABI.
//
// The work is split in three steps, each linear in its input:
//   text    character references are decoded and every piece of text is cleaned once, on its way
//           into the document (html_entities.cpp);
//   tree    a tolerant tokenizer feeds a small tree builder that copes with unclosed and
//           mis-nested tags (html.cpp);
//   render  one walk over the tree writes Markdown (html.cpp).
#pragma once

#include "rce_internal.hpp"

#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace rce::html {

// ---- limits -----------------------------------------------------------------------------------

inline constexpr size_t kMaxInput = size_t{32} << 20;   // bytes of HTML accepted
inline constexpr size_t kMaxOutput = size_t{64} << 20;  // bytes of Markdown produced
inline constexpr size_t kMaxNodes = 8'000'000;          // elements plus text nodes
// Elements nested deeper than this are kept but not opened: their content joins the element at
// the limit. It bounds every stack in the builder and the renderer, whatever the markup does.
inline constexpr size_t kMaxDepth = 512;
// Block quotes and lists nested deeper than this are written without a further prefix, so a line
// prefix stays short however deep the nesting goes.
inline constexpr size_t kMaxIndent = 24;
// A table wider than this is not written as a pipe table.
inline constexpr size_t kMaxColumns = 512;

// Thrown when one of the limits above is passed. Caught inside rce_html_to_markdown, which
// returns RCE_E_LIMIT; it never crosses the ABI.
struct LimitExceeded {};

// ---- characters -------------------------------------------------------------------------------

constexpr bool is_space(unsigned char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f'; }
constexpr bool is_digit(unsigned char c) { return c >= '0' && c <= '9'; }
constexpr bool is_alpha(unsigned char c) { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'); }
constexpr bool is_alnum(unsigned char c) { return is_alpha(c) || is_digit(c); }
constexpr bool is_punct(unsigned char c) { return c > 0x20 && c < 0x7F && !is_alnum(c); }
constexpr char to_lower(unsigned char c) { return static_cast<char>(c >= 'A' && c <= 'Z' ? c + 32 : c); }

// ---- text (html_entities.cpp) -------------------------------------------------------------------

// Every piece of document text passes through these on its way into Doc::text, so the renderer
// only ever sees clean text and the Markdown is always valid UTF-8 that is safe to print:
//   - CR LF and a lone CR become LF; a form feed becomes a space;
//   - NUL and bytes that are not valid UTF-8 become U+FFFD;
//   - the other C0 controls, DEL and the C1 controls are dropped (a page must not be able to put
//     an escape sequence into a terminal through the model's context).

// Append one code point under the rules above.
void append_code_point(std::string& out, char32_t cp);

// Append raw bytes under the rules above. Character references are not decoded.
void append_clean(std::string& out, std::string_view raw);

// Decode the character reference at the start of `s` (s[0] is '&') and append what it stands for.
// Returns the number of bytes consumed, or 0 when `s` does not start with a reference, in which
// case nothing is appended. Numeric references are decoded as browsers do (0x80 to 0x9F through
// Windows-1252, out-of-range values as U+FFFD). A named reference needs its ";" unless it is one
// of the names HTML has always accepted without (&amp, &lt, &copy, ...); inside an attribute such
// a bare name is left alone when "=" or a letter or digit follows, so "?a=1&copy=2" survives.
size_t decode_char_ref(std::string_view s, bool in_attribute, std::string& out);

// Append `raw` with its character references decoded.
void append_decoded(std::string& out, std::string_view raw, bool in_attribute);

// ---- tree (html.cpp) ----------------------------------------------------------------------------

// The elements the converter tells apart. Names that are handled alike share a tag (b and strong,
// thead and tbody, ...); every other element is Other and is transparent.
enum class Tag : uint8_t {
  Root,
  Text,
  Other,      // unknown or purely presentational: its children are rendered in place
  VoidOther,  // meta, link, input, source, ...: no content and nothing to show
  A,
  Article,
  Aside,
  Base,
  Block,      // address, details, figure, fieldset, ...: a block with no markup of its own
  Blockquote,
  Body,
  Br,
  Button,
  Caption,
  Code,       // code, kbd, samp, tt
  Colgroup,
  Dd,
  Del,        // del, s, strike
  Div,        // div, center
  Dl,
  Dt,
  Em,         // em, i
  Footer,
  Form,
  H1,
  H2,
  H3,
  H4,
  H5,
  H6,
  Head,
  Header,
  Hr,
  Html,
  Img,
  Li,
  Main,
  Nav,
  Noscript,
  Ol,
  Optgroup,
  Option,
  P,
  Pre,        // pre, listing, xmp
  Script,     // script, style, iframe, noembed, noframes: raw text that is never shown
  Section,
  Select,     // select, datalist
  Strong,     // strong, b
  Svg,
  Table,
  Tbody,      // thead, tbody, tfoot
  Td,
  Template,
  Textarea,
  Th,
  Title,
  Tr,
  Ul,         // ul, menu, dir
  Count
};

// The attributes the renderer reads. Nothing else is stored.
enum class AttrKey : uint8_t { None, Href, Src, Alt, Class, Start, Colspan, Rowspan };

struct Attr {
  AttrKey key = AttrKey::None;
  uint32_t off = 0;  // the decoded value, a slice of Doc::text
  uint32_t len = 0;
};

struct Node {
  uint32_t parent = 0;
  uint32_t first_child = 0;  // 0 means none: node 0 is the root and is nobody's child or sibling
  uint32_t next = 0;         // next sibling
  // A text node's content is a slice of Doc::text; an element's attributes are a slice of
  // Doc::attrs. One pair of fields serves both, which keeps a node at 24 bytes.
  uint32_t off = 0;
  uint32_t len = 0;
  Tag tag = Tag::Root;
};

struct Doc {
  std::vector<Node> nodes;  // nodes[0] is the root
  std::vector<Attr> attrs;
  std::string text;         // decoded, cleaned text of every text node and stored attribute
  std::string title;        // content of the first <title> outside <svg> and <template>
  std::string base_href;    // href of the first <base> that has one

  std::string_view text_of(const Node& node) const {
    return std::string_view(text).substr(node.off, node.len);
  }
  // The value of an attribute; `found` (may be null) says whether the element carries it at all.
  std::string_view attr(const Node& node, AttrKey key, bool* found = nullptr) const;
};

// Parse `html` into a tree. Never fails on markup; throws LimitExceeded when the tree would need
// more than `max_nodes` nodes.
Doc parse(std::string_view html, size_t max_nodes = kMaxNodes);

// ---- URLs (html.cpp) ----------------------------------------------------------------------------

struct BaseUrl {
  bool usable = false;  // absolute and hierarchical, so a relative reference can be resolved
  std::string scheme;   // without the ":"
  bool has_authority = false;
  std::string authority;  // host, with user info and port when present
  std::string path;
  std::string query;  // with its "?", or empty
};

BaseUrl parse_base(std::string_view url);

// Resolve `ref` against `base` as RFC 3986 section 5.2 describes. Tabs and line breaks inside
// `ref` and whitespace around it are removed first, as browsers do. A reference that already has a
// scheme, or any reference when `base` is not usable, comes back as it is.
std::string resolve_url(const BaseUrl& base, std::string_view ref);

// ---- render (html.cpp) --------------------------------------------------------------------------

// The whole conversion. `base_url` may be empty. Throws LimitExceeded.
std::string to_markdown(std::string_view html, std::string_view base_url);

}  // namespace rce::html
