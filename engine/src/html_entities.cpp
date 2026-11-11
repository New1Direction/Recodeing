// Character references and text cleaning for the HTML to Markdown converter.
//
// The named table is the whole HTML 4 set (252 names, with the code points HTML5 gives them) plus
// the HTML5 names that turn up in real pages: the names for ASCII punctuation (&lpar; &lowbar; ...),
// a few spaces and dashes, and the common arrows and check marks. A name that is not in the table
// is left as it was written.
//
// Limits: the other two thousand HTML5 names, mostly mathematical symbols, are not decoded.
#include "html_internal.hpp"

#include <algorithm>
#include <iterator>

namespace rce::html {
namespace {

struct Entity {
  constexpr Entity(std::string_view name_, char32_t cp_, bool bare_ = false) : name(name_), cp(cp_), bare(bare_) {}
  std::string_view name;
  char32_t cp;
  bool bare;  // also recognised without the closing ";", as HTML has always allowed
};

constexpr bool kBare = true;

// Sorted by name in byte order (capitals first) for the binary search in find_entity.
constexpr Entity kEntities[] = {
    {"AElig", 198, kBare},
    {"AMP", 38, kBare},
    {"Aacute", 193, kBare},
    {"Acirc", 194, kBare},
    {"Agrave", 192, kBare},
    {"Alpha", 913},
    {"Aring", 197, kBare},
    {"Atilde", 195, kBare},
    {"Auml", 196, kBare},
    {"Beta", 914},
    {"COPY", 169, kBare},
    {"Ccedil", 199, kBare},
    {"Chi", 935},
    {"Dagger", 8225},
    {"Delta", 916},
    {"ETH", 208, kBare},
    {"Eacute", 201, kBare},
    {"Ecirc", 202, kBare},
    {"Egrave", 200, kBare},
    {"Epsilon", 917},
    {"Eta", 919},
    {"Euml", 203, kBare},
    {"GT", 62, kBare},
    {"Gamma", 915},
    {"Hat", 94},
    {"Iacute", 205, kBare},
    {"Icirc", 206, kBare},
    {"Igrave", 204, kBare},
    {"Iota", 921},
    {"Iuml", 207, kBare},
    {"Kappa", 922},
    {"LT", 60, kBare},
    {"Lambda", 923},
    {"Leftarrow", 8656},
    {"Mu", 924},
    {"NewLine", 10},
    {"NoBreak", 8288},
    {"NonBreakingSpace", 160},
    {"Ntilde", 209, kBare},
    {"Nu", 925},
    {"OElig", 338},
    {"Oacute", 211, kBare},
    {"Ocirc", 212, kBare},
    {"Ograve", 210, kBare},
    {"Omega", 937},
    {"Omicron", 927},
    {"Oslash", 216, kBare},
    {"Otilde", 213, kBare},
    {"Ouml", 214, kBare},
    {"Phi", 934},
    {"Pi", 928},
    {"Prime", 8243},
    {"Psi", 936},
    {"QUOT", 34, kBare},
    {"REG", 174, kBare},
    {"Rho", 929},
    {"Rightarrow", 8658},
    {"Scaron", 352},
    {"Sigma", 931},
    {"THORN", 222, kBare},
    {"TRADE", 8482},
    {"Tab", 9},
    {"Tau", 932},
    {"Theta", 920},
    {"ThinSpace", 8201},
    {"Uacute", 218, kBare},
    {"Ucirc", 219, kBare},
    {"Ugrave", 217, kBare},
    {"Upsilon", 933},
    {"Uuml", 220, kBare},
    {"Xi", 926},
    {"Yacute", 221, kBare},
    {"Yuml", 376},
    {"ZeroWidthSpace", 8203},
    {"Zeta", 918},
    {"aacute", 225, kBare},
    {"acirc", 226, kBare},
    {"acute", 180, kBare},
    {"aelig", 230, kBare},
    {"agrave", 224, kBare},
    {"alefsym", 8501},
    {"alpha", 945},
    {"amp", 38, kBare},
    {"and", 8743},
    {"ang", 8736},
    {"apos", 39},
    {"approx", 8776},
    {"aring", 229, kBare},
    {"ast", 42},
    {"asymp", 8776},
    {"atilde", 227, kBare},
    {"auml", 228, kBare},
    {"bdquo", 8222},
    {"beta", 946},
    {"brvbar", 166, kBare},
    {"bsol", 92},
    {"bull", 8226},
    {"bullet", 8226},
    {"cap", 8745},
    {"ccedil", 231, kBare},
    {"cedil", 184, kBare},
    {"cent", 162, kBare},
    {"check", 10003},
    {"checkmark", 10003},
    {"chi", 967},
    {"circ", 710},
    {"clubs", 9827},
    {"colon", 58},
    {"comma", 44},
    {"commat", 64},
    {"cong", 8773},
    {"copy", 169, kBare},
    {"crarr", 8629},
    {"cross", 10007},
    {"cup", 8746},
    {"curren", 164, kBare},
    {"dArr", 8659},
    {"dagger", 8224},
    {"darr", 8595},
    {"dash", 8208},
    {"deg", 176, kBare},
    {"delta", 948},
    {"diams", 9830},
    {"divide", 247, kBare},
    {"dollar", 36},
    {"downarrow", 8595},
    {"eacute", 233, kBare},
    {"ecirc", 234, kBare},
    {"egrave", 232, kBare},
    {"empty", 8709},
    {"emptyset", 8709},
    {"emsp", 8195},
    {"ensp", 8194},
    {"epsilon", 949},
    {"equals", 61},
    {"equiv", 8801},
    {"eta", 951},
    {"eth", 240, kBare},
    {"euml", 235, kBare},
    {"euro", 8364},
    {"excl", 33},
    {"exist", 8707},
    {"fnof", 402},
    {"forall", 8704},
    {"frac12", 189, kBare},
    {"frac14", 188, kBare},
    {"frac34", 190, kBare},
    {"frasl", 8260},
    {"gamma", 947},
    {"ge", 8805},
    {"geq", 8805},
    {"grave", 96},
    {"gt", 62, kBare},
    {"hArr", 8660},
    {"hairsp", 8202},
    {"half", 189},
    {"harr", 8596},
    {"hearts", 9829},
    {"hellip", 8230},
    {"horbar", 8213},
    {"hyphen", 8208},
    {"iacute", 237, kBare},
    {"icirc", 238, kBare},
    {"iexcl", 161, kBare},
    {"igrave", 236, kBare},
    {"image", 8465},
    {"infin", 8734},
    {"int", 8747},
    {"iota", 953},
    {"iquest", 191, kBare},
    {"isin", 8712},
    {"iuml", 239, kBare},
    {"kappa", 954},
    {"lArr", 8656},
    {"lambda", 955},
    {"lang", 10216},
    {"laquo", 171, kBare},
    {"larr", 8592},
    {"lbrace", 123},
    {"lbrack", 91},
    {"lceil", 8968},
    {"lcub", 123},
    {"ldquo", 8220},
    {"le", 8804},
    {"leftarrow", 8592},
    {"leq", 8804},
    {"lfloor", 8970},
    {"lowast", 8727},
    {"lowbar", 95},
    {"loz", 9674},
    {"lpar", 40},
    {"lrm", 8206},
    {"lsaquo", 8249},
    {"lsqb", 91},
    {"lsquo", 8216},
    {"lt", 60, kBare},
    {"macr", 175, kBare},
    {"mdash", 8212},
    {"micro", 181, kBare},
    {"middot", 183, kBare},
    {"minus", 8722},
    {"mldr", 8230},
    {"mu", 956},
    {"nabla", 8711},
    {"nbsp", 160, kBare},
    {"ndash", 8211},
    {"ne", 8800},
    {"ni", 8715},
    {"not", 172, kBare},
    {"notin", 8713},
    {"nsub", 8836},
    {"ntilde", 241, kBare},
    {"nu", 957},
    {"num", 35},
    {"numsp", 8199},
    {"oacute", 243, kBare},
    {"ocirc", 244, kBare},
    {"oelig", 339},
    {"ograve", 242, kBare},
    {"oline", 8254},
    {"omega", 969},
    {"omicron", 959},
    {"oplus", 8853},
    {"or", 8744},
    {"ordf", 170, kBare},
    {"ordm", 186, kBare},
    {"oslash", 248, kBare},
    {"otilde", 245, kBare},
    {"otimes", 8855},
    {"ouml", 246, kBare},
    {"para", 182, kBare},
    {"part", 8706},
    {"percnt", 37},
    {"period", 46},
    {"permil", 8240},
    {"perp", 8869},
    {"phi", 966},
    {"phone", 9742},
    {"pi", 960},
    {"piv", 982},
    {"plus", 43},
    {"plusmn", 177, kBare},
    {"pound", 163, kBare},
    {"prime", 8242},
    {"prod", 8719},
    {"prop", 8733},
    {"psi", 968},
    {"puncsp", 8200},
    {"quest", 63},
    {"quot", 34, kBare},
    {"rArr", 8658},
    {"radic", 8730},
    {"rang", 10217},
    {"raquo", 187, kBare},
    {"rarr", 8594},
    {"rbrace", 125},
    {"rbrack", 93},
    {"rceil", 8969},
    {"rcub", 125},
    {"rdquo", 8221},
    {"real", 8476},
    {"reg", 174, kBare},
    {"rfloor", 8971},
    {"rho", 961},
    {"rightarrow", 8594},
    {"rlm", 8207},
    {"rpar", 41},
    {"rsaquo", 8250},
    {"rsqb", 93},
    {"rsquo", 8217},
    {"sbquo", 8218},
    {"scaron", 353},
    {"sdot", 8901},
    {"sect", 167, kBare},
    {"semi", 59},
    {"shy", 173, kBare},
    {"sigma", 963},
    {"sigmaf", 962},
    {"sim", 8764},
    {"sol", 47},
    {"spades", 9824},
    {"star", 9734},
    {"starf", 9733},
    {"sub", 8834},
    {"sube", 8838},
    {"sum", 8721},
    {"sup", 8835},
    {"sup1", 185, kBare},
    {"sup2", 178, kBare},
    {"sup3", 179, kBare},
    {"supe", 8839},
    {"szlig", 223, kBare},
    {"tau", 964},
    {"there4", 8756},
    {"theta", 952},
    {"thetasym", 977},
    {"thinsp", 8201},
    {"thorn", 254, kBare},
    {"tilde", 732},
    {"times", 215, kBare},
    {"trade", 8482},
    {"uArr", 8657},
    {"uacute", 250, kBare},
    {"uarr", 8593},
    {"ucirc", 251, kBare},
    {"ugrave", 249, kBare},
    {"uml", 168, kBare},
    {"uparrow", 8593},
    {"upsih", 978},
    {"upsilon", 965},
    {"uuml", 252, kBare},
    {"verbar", 124},
    {"vert", 124},
    {"weierp", 8472},
    {"xi", 958},
    {"yacute", 253, kBare},
    {"yen", 165, kBare},
    {"yuml", 255, kBare},
    {"zeta", 950},
    {"zwj", 8205},
    {"zwnj", 8204},
};

constexpr bool entities_sorted() {
  for (size_t i = 1; i < std::size(kEntities); i++) {
    if (!(kEntities[i - 1].name < kEntities[i].name)) return false;
  }
  return true;
}
static_assert(entities_sorted(), "kEntities must be sorted by name, with no name twice");

constexpr size_t longest_name(bool bare_only) {
  size_t longest = 0;
  for (const Entity& e : kEntities) {
    if ((e.bare || !bare_only) && e.name.size() > longest) longest = e.name.size();
  }
  return longest;
}
constexpr size_t kLongestName = longest_name(false);
constexpr size_t kLongestBare = longest_name(true);

const Entity* find_entity(std::string_view name) {
  const Entity* const end = std::end(kEntities);
  const Entity* it = std::lower_bound(std::begin(kEntities), end, name,
                                      [](const Entity& e, std::string_view n) { return e.name < n; });
  return it != end && it->name == name ? it : nullptr;
}

// What browsers make of the numeric references 0x80 to 0x9F: the Windows-1252 character at that
// position. Zero marks the five positions Windows-1252 leaves unassigned.
constexpr char32_t kWindows1252[32] = {
    0x20AC, 0,      0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
    0x2039, 0x0152, 0,      0x017D, 0,      0,      0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
    0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0,      0x017E, 0x0178};

int digit_value(unsigned char c, bool hex) {
  if (is_digit(c)) return c - '0';
  if (!hex) return -1;
  const char lower = to_lower(c);
  return lower >= 'a' && lower <= 'f' ? lower - 'a' + 10 : -1;
}

// "&#" digits or "&#x" hex digits, with or without the closing ";".
size_t decode_numeric(std::string_view s, std::string& out) {
  size_t i = 2;
  const bool hex = i < s.size() && (s[i] == 'x' || s[i] == 'X');
  if (hex) i++;
  const size_t first_digit = i;
  uint32_t value = 0;
  for (; i < s.size(); i++) {
    const int digit = digit_value(static_cast<unsigned char>(s[i]), hex);
    if (digit < 0) break;
    // Saturate just past the last code point: any number of digits is still one bad reference.
    value = std::min<uint32_t>(value * (hex ? 16u : 10u) + static_cast<uint32_t>(digit), 0x110000u);
  }
  if (i == first_digit) return 0;
  if (i < s.size() && s[i] == ';') i++;
  char32_t cp = value;
  if (value >= 0x80 && value <= 0x9F && kWindows1252[value - 0x80] != 0) cp = kWindows1252[value - 0x80];
  append_code_point(out, cp);
  return i;
}

size_t decode_named(std::string_view s, bool in_attribute, std::string& out) {
  size_t len = 0;
  while (1 + len < s.size() && len < kLongestName && is_alnum(static_cast<unsigned char>(s[1 + len]))) len++;
  if (len == 0) return 0;
  const std::string_view name = s.substr(1, len);
  if (1 + len < s.size() && s[1 + len] == ';') {
    if (const Entity* e = find_entity(name)) {
      append_code_point(out, e->cp);
      return len + 2;
    }
  }
  // No ";": only the names HTML accepts bare, and the longest one that fits ("&notit;" is "¬it;").
  for (size_t k = std::min(len, kLongestBare); k >= 2; k--) {
    const Entity* e = find_entity(name.substr(0, k));
    if (e == nullptr || !e->bare) continue;
    const unsigned char after = 1 + k < s.size() ? static_cast<unsigned char>(s[1 + k]) : 0;
    if (in_attribute && (after == '=' || is_alnum(after))) return 0;
    append_code_point(out, e->cp);
    return 1 + k;
  }
  return 0;
}

}  // namespace

void append_code_point(std::string& out, char32_t cp) {
  if (cp == '\t' || cp == '\n') {
    out.push_back(static_cast<char>(cp));
  } else if (cp == '\r') {
    out.push_back('\n');
  } else if (cp == '\f') {
    out.push_back(' ');
  } else if (cp == 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) {
    out += "\xEF\xBF\xBD";
  } else if (cp >= 0x20 && !(cp >= 0x7F && cp <= 0x9F)) {
    utf8_append(out, cp);
  }
}

void append_clean(std::string& out, std::string_view raw) {
  const auto* p = reinterpret_cast<const uint8_t*>(raw.data());
  const auto* const end = p + raw.size();
  while (p < end) {
    const uint8_t* const run = p;
    while (p < end && ((*p >= 0x20 && *p < 0x7F) || *p == '\n' || *p == '\t')) p++;
    out.append(reinterpret_cast<const char*>(run), static_cast<size_t>(p - run));
    if (p == end) break;
    if (*p == '\r') {
      out.push_back('\n');
      p += (end - p > 1 && p[1] == '\n') ? 2 : 1;
    } else if (*p < 0x80) {
      append_code_point(out, *p);
      p++;
    } else {
      const Decoded d = utf8_decode(p, end);
      if (d.valid && d.cp > 0x9F) {
        out.append(reinterpret_cast<const char*>(p), d.len);
      } else {
        append_code_point(out, d.cp);  // U+FFFD for a bad byte; nothing for a C1 control
      }
      p += d.len;
    }
  }
}

size_t decode_char_ref(std::string_view s, bool in_attribute, std::string& out) {
  if (s.size() < 2 || s[0] != '&') return 0;
  return s[1] == '#' ? decode_numeric(s, out) : decode_named(s, in_attribute, out);
}

void append_decoded(std::string& out, std::string_view raw, bool in_attribute) {
  size_t pos = 0;
  while (pos < raw.size()) {
    const size_t amp = raw.find('&', pos);
    if (amp == std::string_view::npos) {
      append_clean(out, raw.substr(pos));
      return;
    }
    append_clean(out, raw.substr(pos, amp - pos));
    const size_t used = decode_char_ref(raw.substr(amp), in_attribute, out);
    if (used == 0) out.push_back('&');
    pos = amp + (used == 0 ? 1 : used);
  }
}

}  // namespace rce::html
