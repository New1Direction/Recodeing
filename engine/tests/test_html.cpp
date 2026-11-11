// Tests for rce_html_to_markdown: one group per rule in the header with the exact Markdown
// expected, then broken markup, two whole pages, hostile sizes and shapes, and a fixed-seed fuzz
// loop. The helpers behind the converter (character references, URL resolution) are also tested
// directly through html_internal.hpp.
#include "check.hpp"
#include "html_internal.hpp"
#include "recode_engine.h"

#include <chrono>
#include <cstdint>
#include <cstring>
#include <iterator>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

namespace {

using namespace std::string_view_literals;

struct Converted {
  rce_status status = RCE_OK;
  std::string text;
};

Converted convert(std::string_view html, const char* base = nullptr) {
  rce_buf out{};
  Converted c;
  c.status = rce_html_to_markdown(reinterpret_cast<const uint8_t*>(html.data()), html.size(), base, &out);
  if (out.ptr != nullptr) c.text.assign(reinterpret_cast<const char*>(out.ptr), out.len);
  rce_buf_free(&out);
  return c;
}

// The Markdown for `html`, or a marker no expectation can match when the call failed.
std::string md(std::string_view html, const char* base = nullptr) {
  const Converted c = convert(html, base);
  return c.status == RCE_OK ? c.text : "<status " + std::to_string(c.status) + ">";
}

// Show a string on one line, so a failure can be read.
std::string visible(std::string_view s) {
  std::string out = "\"";
  for (const char c : s) {
    if (c == '\n') {
      out += "\\n";
    } else if (c == '\t') {
      out += "\\t";
    } else if (static_cast<unsigned char>(c) < 0x20) {
      char hex[8];
      std::snprintf(hex, sizeof hex, "\\x%02x", static_cast<unsigned>(static_cast<unsigned char>(c)));
      out += hex;
    } else {
      out += c;
    }
  }
  return out + "\"";
}

struct Case {
  std::string_view html;
  std::string_view want;
};

void run_cases(const char* name, const std::vector<Case>& cases, const char* base = nullptr) {
  for (const Case& c : cases) {
    const std::string got = md(c.html, base);
    check_count++;
    if (got != c.want) {
      check_failures++;
      std::fprintf(stderr, "FAIL %s\n  html: %s\n  got:  %s\n  want: %s\n", name, visible(c.html).c_str(),
                   visible(got).c_str(), visible(c.want).c_str());
    }
  }
}

double seconds_since(std::chrono::steady_clock::time_point start) {
  return std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
}

std::string repeat(std::string_view piece, size_t times) {
  std::string out;
  out.reserve(piece.size() * times);
  for (size_t i = 0; i < times; i++) out += piece;
  return out;
}

// ---- the ABI ------------------------------------------------------------------------------------

void test_api() {
  rce_buf out{};
  const uint8_t one[] = {'x'};
  CHECK_EQ(rce_html_to_markdown(one, 1, nullptr, nullptr), RCE_E_INVAL);
  CHECK_EQ(rce_html_to_markdown(nullptr, 1, nullptr, &out), RCE_E_INVAL);
  CHECK(out.ptr == nullptr && out.len == 0);

  // A NULL pointer with length 0 is a valid empty input, and gives an empty document.
  CHECK_EQ(rce_html_to_markdown(nullptr, 0, nullptr, &out), RCE_OK);
  CHECK(out.ptr != nullptr && out.len == 0 && out.ptr[0] == 0);
  rce_buf_free(&out);
  CHECK(out.ptr == nullptr);

  CHECK_EQ(rce_html_to_markdown(one, 1, "", &out), RCE_OK);
  CHECK(out.len == 2 && std::memcmp(out.ptr, "x\n", 3) == 0);  // ptr[len] is a NUL
  rce_buf_free(&out);

  CHECK_STR(md(""), "");
  CHECK_STR(md("   \n\t  "), "");
  CHECK_STR(md("<html><head></head><body></body></html>"), "");
  CHECK_STR(md("just text"), "just text\n");
}

void test_input_limit() {
  // One byte over 32 MiB is refused before anything is read.
  std::string big((size_t{32} << 20) + 1, ' ');
  Converted c = convert(big);
  CHECK_EQ(c.status, RCE_E_LIMIT);
  CHECK_STR(c.text, "");
  // Exactly 32 MiB is accepted.
  big.pop_back();
  big.replace(0, 8, "<p>edge ");
  c = convert(big);
  CHECK_EQ(c.status, RCE_OK);
  CHECK_STR(c.text, "edge\n");
}

// ---- what is dropped ----------------------------------------------------------------------------

void test_drops() {
  run_cases("drops", {
      {"<p>a</p><script>var x = \"<p>no</p>\"; if (a < b) {}</script><p>b</p>", "a\n\nb\n"},
      {"<style>p > b { color: red }</style><p>a</p>", "a\n"},
      {"<p>a</p><noscript><p>enable js</p><img src=\"t.gif\"></noscript>", "a\n"},
      {"<template><p>tpl</p></template><p>a</p>", "a\n"},
      {"<p>icon <svg viewBox=\"0 0 1 1\"><title>Icon</title><path d=\"M0 0\"/><text>svg text</text></svg> after</p>",
       "icon after\n"},
      {"<p>a</p><iframe src=\"https://ads.example/x\"><p>fallback</p></iframe><p>b</p>", "a\n\nb\n"},
      {"<form><p>Name: <input name=\"n\" value=\"v\"> <select><option>One<option>Two</select> "
       "<textarea>draft &amp; <b>more</b></textarea> <button type=\"submit\">Send</button></p><p>kept</p></form>",
       "Name:\n\nkept\n"},
      {"<datalist id=\"d\"><option value=\"x\">X</option></datalist><p>a</p>", "a\n"},
      // A self-closed <svg> has no content to drop.
      {"<p>a <svg class=\"i\"/> b</p><svg/><p>c</p>", "a b\n\nc\n"},
      {"<p>a<!-- hidden -->b</p><!-- <p>also hidden</p> -->", "ab\n"},
      {"<head><meta charset=\"utf-8\"><link rel=\"stylesheet\" href=\"s.css\"></head><p>a</p>", "a\n"},
  });
}

// ---- which part of the page is rendered ---------------------------------------------------------

void test_main_and_article() {
  run_cases("main and article", {
      {"<nav>menu</nav><main><h1>T</h1><p>body</p></main><footer>foot</footer>", "# T\n\nbody\n"},
      // Every outermost article, in order; what lies between them is not content.
      {"<div><p>side</p></div><article><p>one</p></article><p>between</p>"
       "<article><p>two</p><article><p>nested</p></article></article>",
       "one\n\ntwo\n\nnested\n"},
      // <main> wins over <article>, wherever each one is.
      {"<article><p>teaser</p></article><div><main><p>real</p></main></div>", "real\n"},
      // Inside the chosen part nothing is page furniture any more.
      {"<main><header><h1>T</h1></header><nav>toc</nav><p>x</p><aside>note</aside><footer>f</footer></main>",
       "# T\n\ntoc\n\nx\n\nnote\n\nf\n"},
      // A <main> with nothing to show does not hide the page.
      {"<main><svg></svg></main><p>fallback</p>", "fallback\n"},
      {"<template><main>t</main></template><p>x</p>", "x\n"},
  });
}

void test_page_furniture() {
  run_cases("nav, header, footer, aside", {
      {"<header>site</header><nav>menu</nav><p>content</p><aside>ads</aside><footer>legal</footer>", "content\n"},
      // Wrapper divs do not hide them from the rule.
      {"<div id=\"page\"><header>site</header><div class=\"c\"><p>content</p></div><footer>legal</footer></div>",
       "content\n"},
      // Nested in a section, a quote or a list they belong to the content.
      {"<section><header><h2>Part</h2></header><p>x</p><footer>sig</footer></section>", "## Part\n\nx\n\nsig\n"},
      {"<blockquote><p>q</p><footer>who</footer></blockquote>", "> q\n>\n> who\n"},
      {"<ul><li><nav>in a list</nav></li></ul>", "- in a list\n"},
  });
}

// ---- blocks -------------------------------------------------------------------------------------

void test_headings() {
  run_cases("headings", {
      {"<h1>One</h1><h2>Two</h2><h3>Three</h3><h4>Four</h4><h5>Five</h5><h6>Six</h6>",
       "# One\n\n## Two\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six\n"},
      {"<h2>  Spaced \n out  </h2>", "## Spaced out\n"},
      {"<h2>With <em>em</em>, <code>code</code> and <a href=\"/l\">link</a></h2>",
       "## With *em*, `code` and [link](/l)\n"},
      {"<h2></h2><h3> </h3><h4>&nbsp;</h4><p>x</p>", "x\n"},
      // A heading is one line whatever is inside it.
      {"<h2>a<br>b</h2>", "## a b\n"},
      {"<h2><div>Block</div><p>inside</p></h2>", "## Block inside\n"},
      {"<h2>List: <ul><li>a<li>b</ul><blockquote>q</blockquote><hr>end</h2>", "## List: a b q end\n"},
      // What would start a list or a heading at the start of a line means nothing here.
      {"<h1>1. Intro</h1><h2># hash</h2><h3>- dash</h3>", "# 1. Intro\n\n## # hash\n\n### - dash\n"},
      {"<p>before</p><h2>H</h2><p>after</p>", "before\n\n## H\n\nafter\n"},
  });
}

void test_paragraphs_and_whitespace() {
  run_cases("paragraphs", {
      {"<p>First.</p><p>Second.</p>", "First.\n\nSecond.\n"},
      {"<p>  Hello\n   world\t! </p>", "Hello world !\n"},
      {"loose text<p>para</p>more", "loose text\n\npara\n\nmore\n"},
      {"<div>a</div><div>b</div>", "a\n\nb\n"},
      {"<p>a</p>\n\n\n<p></p><p>   </p><div><div></div></div><p>b</p>", "a\n\nb\n"},
      {"<span>a</span> <span>b</span><span> c</span>", "a b c\n"},
      {"<p>a<span> </span>b</p>", "a b\n"},
      // A no-break space is kept in text; a paragraph of nothing else is not a paragraph.
      {"<p>&nbsp;</p><p>x&nbsp;y</p><p> &nbsp; </p>", "x\xC2\xA0y\n"},
      {"<address>Somewhere</address><details><summary>More</summary>Hidden text</details>",
       "Somewhere\n\nMore\n\nHidden text\n"},
      {"<dl><dt>Term</dt><dd>Meaning</dd><dt>Other<dd>Second</dl>", "Term\n\nMeaning\n\nOther\n\nSecond\n"},
      {"<figure><img src=\"f.png\" alt=\"Fig\"><figcaption>Caption</figcaption></figure>",
       "![Fig](f.png)\n\nCaption\n"},
  });
}

void test_line_breaks_and_rules() {
  run_cases("br and hr", {
      {"<p>a<br>b</p>", "a\nb\n"},
      {"<p>a<br/>b<br />c</p>", "a\nb\nc\n"},
      {"<p>a  <br>  b</p>", "a\nb\n"},
      // Two breaks in a row end the paragraph; more add nothing.
      {"a<br><br>b", "a\n\nb\n"},
      {"<p>a<br><br><br><br>b</p>", "a\n\nb\n"},
      {"<p><br>a<br></p>", "a\n"},
      {"a</br>b", "a\nb\n"},
      {"<p>a</p><hr><p>b</p>", "a\n\n---\n\nb\n"},
      {"<p>a<hr>b", "a\n\n---\n\nb\n"},
      {"<hr><hr/>", "---\n\n---\n"},
  });
}

// ---- inline -------------------------------------------------------------------------------------

void test_emphasis() {
  run_cases("emphasis", {
      {"<p><em>a</em> <i>b</i> <strong>c</strong> <b>d</b> <del>e</del> <s>f</s></p>",
       "*a* *b* **c** **d** ~~e~~ ~~f~~\n"},
      // Whitespace at the edge of an element moves outside the markers.
      {"<p>x<em> padded </em>y</p>", "x *padded* y\n"},
      {"<p>x <b>\n bold</b>.</p>", "x **bold**.\n"},
      // Nothing inside, nothing written.
      {"<p><b></b><i> </i>x</p>", "x\n"},
      {"<p><b><i>both</i></b> <em><em>once</em></em> <b>a<strong>b</strong></b></p>", "***both*** *once* **ab**\n"},
      {"<p>in<em>tra</em>word</p>", "in*tra*word\n"},
      // Two of a kind with nothing between them are one: "**a****b**" would not be strong text.
      {"<p><b>Hello</b><b> world</b> <b>a</b><b>b</b><i>c</i><i>d</i></p>", "**Hello** **world** **ab***cd*\n"},
      {"<p><b><i>a</i></b><b><i>b</i></b>, <b><i>c</i><i>d</i></b>, <b>e</b><span></span><b></b><b>f</b></p>",
       "***ab***, ***cd***, **ef**\n"},
      {"<p><a href=\"/u\"><b>a</b></a><b>b</b> <a href=\"/u\">x</a><a href=\"/u\">y</a></p>",
       "[**a**](/u)**b** [x](/u)[y](/u)\n"},
      {"<p><del>a</del><del>b</del><b>c</b>d<b>e</b></p>", "~~ab~~**c**d**e**\n"},
      // Markers do not span a line break or a block.
      {"<p><strong>bold<br>next</strong></p>", "**bold**\n**next**\n"},
      {"<b><p>one</p><p>two</p></b>", "**one**\n\n**two**\n"},
      {"<p><u>u</u> <mark>m</mark> <small>s</small> <span class=\"x\">sp</span> <abbr title=\"t\">ab</abbr></p>",
       "u m s sp ab\n"},
  });
}

void test_inline_code() {
  run_cases("inline code", {
      {"<p>Run <code>make test</code> now</p>", "Run `make test` now\n"},
      {"<p><code>a `b` c</code></p>", "``a `b` c``\n"},
      {"<p><code>`x`</code></p>", "`` `x` ``\n"},
      {"<p><code>a ``` b</code></p>", "````a ``` b````\n"},
      // Nothing inside code is escaped.
      {"<p><code>*not* _markup_ &lt;b&gt; [x](y)</code></p>", "`*not* _markup_ <b> [x](y)`\n"},
      {"<p><code>  spaced \n out </code></p>", "`spaced out`\n"},
      {"<p><kbd>Ctrl</kbd>+<samp>C</samp> <tt>old</tt></p>", "`Ctrl`+`C` `old`\n"},
      {"<p><code></code><code> </code>x</p>", "x\n"},
      {"<p><code>a<b>b</b><br>c</code></p>", "`ab c`\n"},
  });
}

void test_links() {
  const char* base = "https://example.com/docs/guide/intro.html?x=1#top";
  run_cases("links against a base", {
      {"<a href=\"page.html\">t</a>", "[t](https://example.com/docs/guide/page.html)\n"},
      {"<a href=\"./a/./b\">t</a>", "[t](https://example.com/docs/guide/a/b)\n"},
      {"<a href=\"../api/\">t</a>", "[t](https://example.com/docs/api/)\n"},
      {"<a href=\"../../x\">t</a>", "[t](https://example.com/x)\n"},
      {"<a href=\"../../../../x\">t</a>", "[t](https://example.com/x)\n"},
      {"<a href=\"/root?q=1\">t</a>", "[t](https://example.com/root?q=1)\n"},
      {"<a href=\"//cdn.example.org/lib.js\">t</a>", "[t](https://cdn.example.org/lib.js)\n"},
      {"<a href=\"#frag\">t</a>", "[t](https://example.com/docs/guide/intro.html?x=1#frag)\n"},
      {"<a href=\"?q=2\">t</a>", "[t](https://example.com/docs/guide/intro.html?q=2)\n"},
      {"<a href=\"\">t</a>", "[t](https://example.com/docs/guide/intro.html?x=1)\n"},
      {"<a href=\"https://other.test/a?b#c\">t</a>", "[t](https://other.test/a?b#c)\n"},
      {"<a href=\"mailto:a@b.c\">m</a> <a href=\"tel:+123\">p</a>", "[m](mailto:a@b.c) [p](tel:+123)\n"},
      // Links that run code or carry their own payload are left as plain text.
      {"<a href=\"javascript:void(0)\">js</a> <a href=\" JavaScript:alert(1)\">JS</a> "
       "<a href=\"java\nscript:x\">split</a> <a href=\"data:text/html,x\">data</a> <a href=\"vbscript:x\">vb</a>",
       "js JS split data vb\n"},
      {"<img src=\"/a.png\" alt=\"An image\">", "![An image](https://example.com/a.png)\n"},
  }, base);

  run_cases("links", {
      // Without a base a link stays as written.
      {"<a href=\"../up\">u</a> <a href=\"#f\">f</a> <a href=\"p.html\">p</a>", "[u](../up) [f](#f) [p](p.html)\n"},
      {"<a href=\"\">empty</a>", "empty\n"},
      {"<a>anchor</a> <a name=\"top\">named</a>", "anchor named\n"},
      {"<a href=\"https://x.test/\"><b>bold</b> link</a>", "[**bold** link](https://x.test/)\n"},
      {"x <a href=\"/t\"> padded </a> y", "x [padded](/t) y\n"},
      // A link with nothing to show is nothing.
      {"<a href=\"/e\"></a><a href=\"/i\"><svg></svg></a><a href=\"/s\"> </a>x", "x\n"},
      // The destination cannot end early or break the line.
      {"<a href=\"/a b(c\">x</a>", "[x](/a%20b%28c)\n"},
      {"<a href=\"/x<y>\\z\">x</a>", "[x](/x%3Cy%3E%5Cz)\n"},
      {"<a href=\"https://en.wikipedia.org/wiki/Pipeline_(Unix)\">p</a>",
       "[p](https://en.wikipedia.org/wiki/Pipeline_(Unix))\n"},
      {"<a href=\" \n /a\tb \">x</a>", "[x](/ab)\n"},
      {"<a href=\"/x\">[bracket] text</a>", "[\\[bracket\\] text](/x)\n"},
      // Links do not nest: the second one ends the first.
      {"<a href=\"/1\">one <a href=\"/2\">two</a> three</a>", "[one](/1) [two](/2) three\n"},
      // A link around blocks is repeated on each of them.
      {"<a href=\"/card\"><div><h3>Title</h3><p>blurb</p></div></a>", "### [Title](/card)\n\n[blurb](/card)\n"},
      // Only the attributes that matter are read, whatever surrounds them.
      {"<a class=\"btn\" title=\"a > b\" HREF='/q' id=x>t</a>", "[t](/q)\n"},
      {"<a href=/unquoted>t</a> <a href = \"/spaced\" >u</a>", "[t](/unquoted) [u](/spaced)\n"},
      {"<a href=\"/first\" href=\"/second\">t</a>", "[t](/first)\n"},
      {"<a href=\"/s?a=1&copy=2&amp;b=3&lt=4\">t</a>", "[t](/s?a=1&copy=2&b=3&lt=4)\n"},
  });

  // <base href> moves the base, as it does in a browser.
  CHECK_STR(md("<base href=\"https://cdn.example.com/assets/\"><a href=\"x.css\">l</a>"),
            "[l](https://cdn.example.com/assets/x.css)\n");
  CHECK_STR(md("<head><base href=\"../c/\"></head><a href=\"d\">l</a>", "https://e.org/a/b/page"),
            "[l](https://e.org/a/c/d)\n");
  CHECK_STR(md("<base target=\"_blank\"><base href=\"/one/\"><base href=\"/two/\"><a href=\"d\">l</a>", "http://h/"),
            "[l](http://h/one/d)\n");
  // A base that cannot be used leaves links alone.
  CHECK_STR(md("<a href=\"d\">l</a>", "not a url"), "[l](d)\n");
  CHECK_STR(md("<a href=\"d\">l</a>", "mailto:someone@example.com"), "[l](d)\n");
}

void test_url_resolution() {
  using rce::html::parse_base;
  using rce::html::resolve_url;
  // RFC 3986 section 5.4, normal and abnormal examples.
  const rce::html::BaseUrl base = parse_base("http://a/b/c/d;p?q");
  CHECK(base.usable);
  struct Row {
    const char* ref;
    const char* want;
  };
  const Row rows[] = {
      {"g:h", "g:h"},
      {"g", "http://a/b/c/g"},
      {"./g", "http://a/b/c/g"},
      {"g/", "http://a/b/c/g/"},
      {"/g", "http://a/g"},
      {"//g", "http://g"},
      {"?y", "http://a/b/c/d;p?y"},
      {"g?y", "http://a/b/c/g?y"},
      {"#s", "http://a/b/c/d;p?q#s"},
      {"g#s", "http://a/b/c/g#s"},
      {"g?y#s", "http://a/b/c/g?y#s"},
      {";x", "http://a/b/c/;x"},
      {"g;x", "http://a/b/c/g;x"},
      {"g;x?y#s", "http://a/b/c/g;x?y#s"},
      {"", "http://a/b/c/d;p?q"},
      {".", "http://a/b/c/"},
      {"./", "http://a/b/c/"},
      {"..", "http://a/b/"},
      {"../", "http://a/b/"},
      {"../g", "http://a/b/g"},
      {"../..", "http://a/"},
      {"../../", "http://a/"},
      {"../../g", "http://a/g"},
      {"../../../g", "http://a/g"},
      {"../../../../g", "http://a/g"},
      {"/./g", "http://a/g"},
      {"/../g", "http://a/g"},
      {"g.", "http://a/b/c/g."},
      {".g", "http://a/b/c/.g"},
      {"g..", "http://a/b/c/g.."},
      {"..g", "http://a/b/c/..g"},
      {"./../g", "http://a/b/g"},
      {"./g/.", "http://a/b/c/g/"},
      {"g/./h", "http://a/b/c/g/h"},
      {"g/../h", "http://a/b/c/h"},
      {"g;x=1/./y", "http://a/b/c/g;x=1/y"},
      {"g;x=1/../y", "http://a/b/c/y"},
      {"g?y/./x", "http://a/b/c/g?y/./x"},
      {"g?y/../x", "http://a/b/c/g?y/../x"},
      {"g#s/./x", "http://a/b/c/g#s/./x"},
      {"g#s/../x", "http://a/b/c/g#s/../x"},
      {"http:g", "http:g"},
  };
  for (const Row& row : rows) {
    const std::string got = resolve_url(base, row.ref);
    check_count++;
    if (got != row.want) {
      check_failures++;
      std::fprintf(stderr, "FAIL resolve \"%s\": got %s, want %s\n", row.ref, got.c_str(), row.want);
    }
  }

  CHECK_STR(resolve_url(parse_base("https://example.com"), "a"), "https://example.com/a");
  CHECK_STR(resolve_url(parse_base("https://example.com"), "?q"), "https://example.com?q");
  CHECK_STR(resolve_url(parse_base("https://example.com/"), "a/b/"), "https://example.com/a/b/");
  CHECK_STR(resolve_url(parse_base("https://u:p@h:8443/x/y?z#f"), "../w"), "https://u:p@h:8443/w");
  CHECK_STR(resolve_url(parse_base("file:///home/u/doc.html"), "img.png"), "file:///home/u/img.png");
  CHECK_STR(resolve_url(parse_base("  https://h/a/\n"), "b"), "https://h/a/b");
  CHECK_STR(resolve_url(parse_base("HTTPS://H/a"), "//other/x"), "HTTPS://other/x");

  // Nothing to resolve against: the reference comes back cleaned and otherwise untouched.
  CHECK(!parse_base("").usable);
  CHECK(!parse_base("example.com/path").usable);
  CHECK(!parse_base("mailto:a@b.c").usable);
  CHECK(!parse_base("/just/a/path").usable);
  CHECK_STR(resolve_url(parse_base(""), "  ../x \t"), "../x");
  CHECK_STR(resolve_url(parse_base("mailto:a@b.c"), "x"), "x");
}

void test_images() {
  run_cases("images", {
      {"<img src=\"pic.jpg\">", "![](pic.jpg)\n"},
      {"<p>text <img src=\"i.png\" alt=\"i\"> more</p>", "text ![i](i.png) more\n"},
      // No usable source: the description stands in, as a word of its own.
      {"<img alt=\"no source\"><img src=\"\" alt=\" either\">", "no source either\n"},
      {"<p>click<img alt=\"the icon\">now</p>", "click the icon now\n"},
      {"<img src=\"data:image/png;base64,AAAA\" alt=\"inline\">", "inline\n"},
      {"<img src=\"data:image/gif;base64,R0lGOD\">x", "x\n"},
      {"<a href=\"/full\"><img src=\"/thumb.png\" alt=\"Thumb\"></a>", "[![Thumb](/thumb.png)](/full)\n"},
      {"<img src=\"a.png\" alt=\"a [b] \n c\">", "![a \\[b\\] c](a.png)\n"},
      {"<img src=\"my pic.png\" alt='single \"quoted\"'/>", "![single \"quoted\"](my%20pic.png)\n"},
      {"<picture><source srcset=\"a.webp\"><img src=\"a.jpg\" alt=\"A\"></picture>", "![A](a.jpg)\n"},
  });
}

// ---- lists, quotes, code, tables ----------------------------------------------------------------

void test_lists() {
  run_cases("lists", {
      {"<ul><li>a</li><li>b</li></ul>", "- a\n- b\n"},
      {"<ol><li>a</li><li>b</li><li>c</li></ol>", "1. a\n2. b\n3. c\n"},
      {"<ul>\n  <li>\n    spaced\n  </li>\n  <li>out</li>\n</ul>", "- spaced\n- out\n"},
      {"<ul><li>One</li><li>Two<ul><li>Two A</li><li>Two B</li></ul></li><li>Three</li></ul>",
       "- One\n- Two\n  - Two A\n  - Two B\n- Three\n"},
      {"<ol><li>a</li><li>b<ol><li>c</li><li>d</li></ol></li><li>e</li></ol>", "1. a\n2. b\n   1. c\n   2. d\n3. e\n"},
      {"<ul><li>1<ul><li>2<ol><li>3<ul><li>4</li></ul></li></ol></li></ul></li></ul>",
       "- 1\n  - 2\n    1. 3\n       - 4\n"},
      // The indent under an item is as wide as its marker.
      {"<ol start=\"9\"><li>a</li><li>b<ul><li>c</li></ul></li></ol>", "9. a\n10. b\n    - c\n"},
      {"<ol start=\"0\"><li>z</li></ol><ol start=\"-3\"><li>y</li></ol><ol start=\"x\"><li>w</li></ol>",
       "0. z\n\n1. y\n\n1. w\n"},
      {"<p>Intro:</p><ul><li>a</li></ul><p>Outro</p>", "Intro:\n\n- a\n\nOutro\n"},
      // Paragraphs inside an item are spaced; the items themselves stay together.
      {"<ul><li><p>a</p><p>b</p></li><li><p>c</p></li></ul>", "- a\n\n  b\n- c\n"},
      {"<ul><li>a<ul><li>b</li></ul>c</li><li>d</li></ul>", "- a\n  - b\n\n  c\n- d\n"},
      {"<ul><li>a<br>b</li></ul>", "- a\n  b\n"},
      // An item with nothing in it is not written, but an ordered list still counts it.
      {"<ul><li></li><li> </li><li>x</li></ul>", "- x\n"},
      {"<ol><li>a</li><li></li><li>c</li></ol>", "1. a\n3. c\n"},
      {"<ul><li>Run:<pre>make</pre></li><li>Done</li></ul>", "- Run:\n\n  ```\n  make\n  ```\n- Done\n"},
      {"<ul><li><blockquote>q</blockquote></li><li><h3>H</h3></li></ul>", "- > q\n- ### H\n"},
      {"<menu><li>m</li></menu><dir><li>d</li></dir>", "- m\n\n- d\n"},
      // Items without a list around them.
      {"<li>a</li><li>b</li>", "- a\n\n- b\n"},
      // Text that looks like a marker is escaped inside an item too.
      {"<ul><li>- dash</li><li>1. one</li></ul>", "- \\- dash\n- 1\\. one\n"},
      // End tags left out.
      {"<ul><li>a<li>b<ul><li>c<li>d</ul><li>e</ul>", "- a\n- b\n  - c\n  - d\n- e\n"},
  });
}

void test_blockquotes() {
  run_cases("blockquotes", {
      {"<blockquote>simple</blockquote>", "> simple\n"},
      {"<blockquote><p>a</p><p>b</p></blockquote>", "> a\n>\n> b\n"},
      {"<blockquote>a<blockquote>b</blockquote></blockquote>", "> a\n>\n> > b\n"},
      {"<blockquote><blockquote>inner</blockquote>outer</blockquote>", "> > inner\n>\n> outer\n"},
      {"<blockquote><ul><li>a</li><li>b</li></ul></blockquote>", "> - a\n> - b\n"},
      {"<blockquote>a<br>b</blockquote>", "> a\n> b\n"},
      {"<p>x</p><blockquote>q</blockquote><p>y</p>", "x\n\n> q\n\ny\n"},
      {"<blockquote><pre>a\n\nb</pre></blockquote>", "> ```\n> a\n>\n> b\n> ```\n"},
      {"<blockquote></blockquote><blockquote> </blockquote><p>x</p>", "x\n"},
      {"<blockquote>&gt; quoted &gt; text</blockquote>", "> \\> quoted > text\n"},
  });
}

void test_code_blocks() {
  run_cases("code blocks", {
      {"<pre><code class=\"language-python\">def f():\n    return 1\n</code></pre>",
       "```python\ndef f():\n    return 1\n```\n"},
      {"<pre class=\"lang-js\">let x = 1;</pre>", "```js\nlet x = 1;\n```\n"},
      {"<pre class=\"language-rust\"><code>fn main() {}</code></pre>", "```rust\nfn main() {}\n```\n"},
      {"<pre>\n  <code class=\"hljs language-c++ numbered\">int x;</code></pre>", "```c++\n  int x;\n```\n"},
      {"<pre><code class=\"lang-objective-c\">id x;</code></pre>", "```objective-c\nid x;\n```\n"},
      {"<pre>plain</pre>", "```\nplain\n```\n"},
      {"<pre class=\"highlight\"><code class=\"sourceCode\">x</code></pre>", "```\nx\n```\n"},
      // A class that is not a plain language name names nothing.
      {"<pre><code class=\"language-`evil` language-\">x</code></pre>", "```\nx\n```\n"},
      // The fence is longer than any run of backticks in the code.
      {"<pre>a\n```\nb</pre>", "````\na\n```\nb\n````\n"},
      {"<pre>````md\n```js\nx\n```\n````</pre>", "`````\n````md\n```js\nx\n```\n````\n`````\n"},
      {"<pre>echo `date` ``x``</pre>", "```\necho `date` ``x``\n```\n"},
      // Whitespace inside is kept; empty lines at the ends go, and long gaps shrink to two lines.
      {"<pre>  two\n\tfour  \n\n\n\n\nend\n</pre>", "```\n  two\n\tfour\n\n\nend\n```\n"},
      {"<pre>\n\n  first\nlast\n\n</pre>", "```\n  first\nlast\n```\n"},
      // Nothing inside is escaped, and markup inside only contributes its text.
      {"<pre>if (a &lt; b &amp;&amp; c) {<br>  <span class=\"k\">return</span> *p_q[0];<br>}</pre>",
       "```\nif (a < b && c) {\n  return *p_q[0];\n}\n```\n"},
      {"<pre><div class=\"line\">a</div><div class=\"line\">b</div></pre>", "```\na\nb\n```\n"},
      {"<pre>  \n </pre><p>x</p>", "x\n"},
      {"<xmp><b>raw</b> &amp;</xmp>", "```\n<b>raw</b> &amp;\n```\n"},
      {"<pre>a\r\nb\rc</pre>", "```\na\nb\nc\n```\n"},
      {"<p>x</p><pre>code</pre><p>y</p>", "x\n\n```\ncode\n```\n\ny\n"},
      // In a heading there is no room for a block.
      {"<h2>Use <pre>make\n all</pre></h2>", "## Use `make all`\n"},
  });
}

void test_tables() {
  run_cases("tables", {
      {"<table><tr><th>Name</th><th>Value</th></tr><tr><td>a</td><td>1</td></tr></table>",
       "| Name | Value |\n| --- | --- |\n| a | 1 |\n"},
      {"<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody>"
       "<tfoot><tr><td>s</td><td>t</td></tr></tfoot></table>",
       "| A | B |\n| --- | --- |\n| 1 | 2 |\n| s | t |\n"},
      // Without header cells the first row is still the header: a pipe table needs one.
      {"<table>\n <tr>\n  <td>a</td>\n  <td>b</td>\n </tr>\n <tr>\n  <td>c</td>\n  <td>d</td>\n </tr>\n</table>",
       "| a | b |\n| --- | --- |\n| c | d |\n"},
      // Bars are escaped, in code as well.
      {"<table><tr><td>a|b</td><td><code>x || y</code></td></tr></table>",
       "| a\\|b | `x \\|\\| y` |\n| --- | --- |\n"},
      {"<table><tr><td><b>bold</b> and <a href=\"/l\">link</a></td><td>line<br>break</td></tr></table>",
       "| **bold** and [link](/l) | line break |\n| --- | --- |\n"},
      {"<table><tr><td></td><td>&nbsp;</td><td> x </td></tr></table>", "| | | x |\n| --- | --- | --- |\n"},
      {"<table><tr><td><p>one</p><p>two</p></td><td>- 1. # not markup here</td></tr></table>",
       "| one two | - 1. # not markup here |\n| --- | --- |\n"},
      // The header row is padded to the full width; later rows may be short.
      {"<table><tr><td>a</td></tr><tr><td>b</td><td>c</td><td>d</td></tr><tr><td>e</td></tr></table>",
       "| a | | |\n| --- | --- | --- |\n| b | c | d |\n| e |\n"},
      {"<table><tr><th colspan=\"2\">Wide</th><th>C</th></tr><tr><td>1</td><td>2</td><td>3</td></tr></table>",
       "| Wide | | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n"},
      // A cell that spans rows leaves an empty cell in the rows below, so columns stay in line.
      {"<table><tr><th>A</th><th>B</th></tr><tr><td rowspan=\"2\">r</td><td>1</td></tr><tr><td>2</td></tr></table>",
       "| A | B |\n| --- | --- |\n| r | 1 |\n| | 2 |\n"},
      {"<table><tr><td rowspan=2 colspan=2>x</td><td>a</td></tr><tr><td>b</td></tr>"
       "<tr><td>1</td><td>2</td><td>3</td></tr></table>",
       "| x | | a |\n| --- | --- | --- |\n| | | b |\n| 1 | 2 | 3 |\n"},
      {"<table><tr><td>a</td><td rowspan=3>b</td></tr><tr><td>c</td></tr><tr></tr><tr><td>d</td></tr>"
       "<tr><td>e</td><td>f</td></tr></table>",
       "| a | b |\n| --- | --- |\n| c | |\n| d | |\n| e | f |\n"},
      {"<table><tr><td rowspan=\"0\">a</td><td rowspan=\"x\">b</td></tr><tr><td>c</td><td>d</td></tr></table>",
       "| a | b |\n| --- | --- |\n| c | d |\n"},
      // A column that exists only because of a span still counts.
      {"<table><tr><td rowspan=2>a</td></tr><tr><td>b</td></tr></table>", "| a | |\n| --- | --- |\n| | b |\n"},
      {"<table><caption>Results</caption><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>",
       "Results\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n"},
      {"<table><colgroup><col><col></colgroup><tr></tr><tr><td>a</td><td>b</td></tr></table>",
       "| a | b |\n| --- | --- |\n"},
      {"<p>x</p><table><tr><td>a</td><td>b</td></tr></table><p>y</p>", "x\n\n| a | b |\n| --- | --- |\n\ny\n"},
      {"<ul><li>T:<table><tr><td>a</td><td>b</td></tr></table></li></ul>", "- T:\n\n  | a | b |\n  | --- | --- |\n"},
      // End tags left out, and cells with no row around them.
      {"<table><tr><td>a<td>b<tr><td>c<td>d</table>", "| a | b |\n| --- | --- |\n| c | d |\n"},
      {"<table><td>a<td>b</table>", "| a | b |\n| --- | --- |\n"},
      {"<table><tbody><td>a<th>b</table>", "| a | b |\n| --- | --- |\n"},
      // A new row or cell ends whatever the one before it left open.
      {"<table><caption>Cap<tr><td>a<td>b</table>", "Cap\n\n| a | b |\n| --- | --- |\n"},
      {"<table><tr><td>a<div>x<tr><td>b<i>i<td>c</table>", "| a x | |\n| --- | --- |\n| b*i* | c |\n"},
      {"<table><thead><tr><th>h<th>k<tbody><tr><td>1<td>2<tfoot><tr><td>f<td>g</table>",
       "| h | k |\n| --- | --- |\n| 1 | 2 |\n| f | g |\n"},
      // Hidden inputs and a form wrapped around the rows do not stop a table being a table.
      {"<table><form action=\"/f\"><input type=\"hidden\" name=\"t\"><tr><td>a</td><td>b</td></tr></form></table>",
       "| a | b |\n| --- | --- |\n"},
      // Line numbers beside the code, the way older highlighters do it: two blocks, in order.
      {"<table><tr><td><pre>1\n2</pre></td><td><pre>a\nb</pre></td></tr></table>",
       "```\n1\n2\n```\n\n```\na\nb\n```\n"},
      // Rows and cells with no table around them are plain blocks.
      {"<tr><td>a<td>b<tr><th>c", "a\n\nb\n\nc\n"},
      // Layout tables: one column, or blocks in the cells. The cells are rendered in order.
      {"<table><tr><td>only</td></tr><tr><td>cells</td></tr></table>", "only\n\ncells\n"},
      {"<table><tr><td><h2>H</h2><p>para</p></td><td><ul><li>x</li></ul></td></tr></table>",
       "## H\n\npara\n\n- x\n"},
      {"<table><tr><td><table><tr><td>inner a</td><td>inner b</td></tr></table></td><td>side</td></tr></table>",
       "| inner a | inner b |\n| --- | --- |\n\nside\n"},
      {"<table>stray<tr><td>a</td><td>b</td></tr></table>", "stray\n\na\n\nb\n"},
  });

  // Wider than a pipe table is worth: rendered cell by cell.
  const std::string wide = "<table><tr>" + repeat("<td>c</td>", rce::html::kMaxColumns + 1) + "</tr></table>";
  const std::string wide_md = md(wide);
  CHECK(wide_md.starts_with("c\n\nc\n\nc\n"));
  CHECK(wide_md.find('|') == std::string::npos);
  const std::string widest = "<table><tr>" + repeat("<td>c</td>", rce::html::kMaxColumns) + "</tr></table>";
  CHECK(md(widest).starts_with("| c | c |"));
  // A huge colspan cannot make the output huge.
  CHECK_STR(md("<table><tr><td colspan=\"999999999\">a</td><td>b</td></tr></table>"), "a\n\nb\n");
}

// ---- text ---------------------------------------------------------------------------------------

void test_escaping() {
  run_cases("escaping", {
      // Escaped: these would be markup.
      {"<p>1. not a list</p>", "1\\. not a list\n"},
      {"<p>2024. A year</p><p>7) seven</p>", "2024\\. A year\n\n7\\) seven\n"},
      {"<p>* star</p><p>*emphasis* and **strong**</p>", "\\* star\n\n\\*emphasis\\* and \\*\\*strong\\*\\*\n"},
      {"<p>_private and __init__</p>", "\\_private and \\_\\_init\\_\\_\n"},
      {"<p># not heading</p><p>## nor this</p><p>#</p>", "\\# not heading\n\n\\## nor this\n\n\\#\n"},
      {"<p>- dash</p><p>+ plus</p><p>---</p><p>===</p>", "\\- dash\n\n\\+ plus\n\n\\---\n\n\\===\n"},
      {"<p>&gt; quote</p>", "\\> quote\n"},
      {"<p>a &lt;div&gt; tag and &lt;/p&gt; and &lt;!-- c --&gt;</p>", "a \\<div> tag and \\</p> and \\<!-- c -->\n"},
      {"<p>&amp;amp; &amp;#65; &amp;#x41;</p>", "\\&amp; \\&#65; \\&#x41;\n"},
      {"<p>[x](y) ![i](j)</p>", "[x]\\(y) ![i]\\(j)\n"},
      {"<p>[ref]: http://x</p>", "[ref]\\: http://x\n"},
      {"<p>use `code` here</p>", "use \\`code\\` here\n"},
      {"<p>~~gone~~</p>", "\\~\\~gone\\~\\~\n"},
      {"<p>a\\*b \\</p>", "a\\\\\\*b \\\\\n"},
      {"<p>a<br>- b<br>1. c<br># d</p>", "a\n\\- b\n1\\. c\n\\# d\n"},
      // Not escaped: these mean nothing to Markdown where they stand.
      {"<p>2 * 3 = 6</p>", "2 * 3 = 6\n"},
      {"<p>snake_case and a_b_c.txt</p>", "snake_case and a_b_c.txt\n"},
      {"<p>a - b, x+y, +1, -1, a-b, 3.14, v1.2), 10.5</p>", "a - b, x+y, +1, -1, a-b, 3.14, v1.2), 10.5\n"},
      {"<p>#hashtag and C# and a #1</p>", "#hashtag and C# and a #1\n"},
      {"<p>a &lt; b, x &lt;= y, &lt;3, 1 &gt; 0, a -&gt; b</p>", "a < b, x <= y, <3, 1 > 0, a -> b\n"},
      {"<p>AT&amp;T, a &amp; b, &amp;c, x&amp;y;</p>", "AT&T, a & b, &c, x\\&y;\n"},
      {"<p>[1] see (note) and [a][b]: c</p>", "[1] see (note) and [a][b]: c\n"},
      {"<p>C:\\Users\\me and ~5 and a=b and a:b</p>", "C:\\Users\\me and ~5 and a=b and a:b\n"},
      {"<p>100% | pipes | are fine here!</p>", "100% | pipes | are fine here!\n"},
      {"<p>e.g. 1.5x and (1.) no</p>", "e.g. 1.5x and (1.) no\n"},
  });
}

void test_title() {
  run_cases("title", {
      {"<title>T</title><body><p>x</p>", "# T\n\nx\n"},
      // The body already starts with it.
      {"<html><head><title>T</title></head><body><h1>T</h1><p>x</p></body></html>", "# T\n\nx\n"},
      {"<title>\n  A &amp; B\n</title><h1>A &amp;\n B</h1>", "# A & B\n"},
      {"<title>Hello World</title><h1>Hello <em>World</em></h1>", "# Hello *World*\n"},
      {"<title>T</title><h2>T</h2><p>x</p>", "## T\n\nx\n"},
      {"<title>T</title><nav>skipped</nav><div><h1>T</h1></div>", "# T\n"},
      // It does not.
      {"<title>T</title><h1>Other</h1><p>x</p>", "# T\n\n# Other\n\nx\n"},
      {"<title>T</title><p>intro</p><h1>T</h1>", "# T\n\nintro\n\n# T\n"},
      {"<title>T</title><blockquote><h1>T</h1></blockquote>", "# T\n\n> # T\n"},
      {"<title>Only</title>", "# Only\n"},
      {"<title> </title><p>x</p>", "x\n"},
      {"<title></title><title>Second</title><p>x</p>", "x\n"},
      {"<title>One</title><title>Two</title>", "# One\n"},
      {"<title>C# &lt;b&gt; *x* 1.</title>", "# C# \\<b> \\*x\\* 1.\n"},
      // Not the document's title.
      {"<svg><title>Icon</title></svg><p>x</p>", "x\n"},
      // Everything after an unclosed <title> is title text, as in a browser.
      {"<title>Oops<p>text</p>", "# Oops\\<p>text\\</p>\n"},
      // The title is found wherever it is, and the body may be chosen by <main>.
      {"<body><main><p>m</p></main><title>Late</title></body>", "# Late\n\nm\n"},
  });
}

std::string decoded(std::string_view s, bool in_attribute = false) {
  std::string out;
  rce::html::append_decoded(out, s, in_attribute);
  return out;
}

void test_character_references() {
  CHECK_STR(decoded("&amp;&lt;&gt;&quot;&apos;"), "&<>\"'");
  CHECK_STR(decoded("&#65;&#x42;&#X43;&#x1F600;&#128512;"), "ABC\xF0\x9F\x98\x80\xF0\x9F\x98\x80");
  CHECK_STR(decoded("&nbsp;&copy;&eacute;&Eacute;&hellip;&mdash;&rarr;&euro;&alpha;&Omega;&yuml;&AElig;"),
            "\xC2\xA0\xC2\xA9\xC3\xA9\xC3\x89\xE2\x80\xA6\xE2\x80\x94\xE2\x86\x92\xE2\x82\xAC\xCE\xB1\xCE\xA9\xC3\xBF\xC3\x86");
  CHECK_STR(decoded("&zwnj;|&lang;&rang;|&hearts;&diams;|&thetasym;&piv;|&there4;"),
            "\xE2\x80\x8C|\xE2\x9F\xA8\xE2\x9F\xA9|\xE2\x99\xA5\xE2\x99\xA6|\xCF\x91\xCF\x96|\xE2\x88\xB4");
  CHECK_STR(decoded("&lpar;&rpar;&lowbar;&ast;&lsqb;&rsqb;&check;&Tab;|&NewLine;|"), "()_*[]\xE2\x9C\x93\t|\n|");
  // The old names work without their semicolon; the longest one that fits wins.
  CHECK_STR(decoded("&amp &lt&gt &copy 2024 &AMP"), "& <> \xC2\xA9 2024 &");
  CHECK_STR(decoded("&notit; &notin; &not"), "\xC2\xACit; \xE2\x88\x89 \xC2\xAC");
  CHECK_STR(decoded("&ampere &copyright"), "&ere \xC2\xA9right");
  // Names are case-sensitive, and newer names need the semicolon.
  CHECK_STR(decoded("&Amp; &hellip &rarr x"), "&Amp; &hellip &rarr x");
  // Not references at all.
  CHECK_STR(decoded("&bogus; &; &#; &#x; &#xg; & && &1; a&"), "&bogus; &; &#; &#x; &#xg; & && &1; a&");
  CHECK_STR(decoded("&#65 &#x41g &#0065;"), "A Ag A");
  // Numbers a browser repairs.
  CHECK_STR(decoded("&#0;|&#x80;|&#150;|&#x9F;|&#xD800;|&#x110000;|&#99999999999999999999;|&#xFFFFFFFFFF;"),
            "\xEF\xBF\xBD|\xE2\x82\xAC|\xE2\x80\x93|\xC5\xB8|\xEF\xBF\xBD|\xEF\xBF\xBD|\xEF\xBF\xBD|\xEF\xBF\xBD");
  // Control characters do not come in through a reference either.
  CHECK_STR(decoded("a&#27;[31mb&#x7;&#127;&#129;&#13;c&#12;d"), "a[31mb\nc d");

  // In an attribute a bare name before "=" or a letter or digit is left alone.
  CHECK_STR(decoded("?a=1&copy=2&amp;b=3&lt=4&reg1&amp", true), "?a=1&copy=2&b=3&lt=4&reg1&");
  CHECK_STR(decoded("&notit; &amp;=1 &ampere &copy;x &lt", true), "&notit; &=1 &ampere \xC2\xA9x <");

  size_t used = 99;
  std::string out;
  used = rce::html::decode_char_ref("&amp;rest", false, out);
  CHECK_EQ(used, size_t{5});
  CHECK_STR(out, "&");
  CHECK_EQ(rce::html::decode_char_ref("&", false, out), size_t{0});
  CHECK_EQ(rce::html::decode_char_ref("&#", false, out), size_t{0});
  CHECK_EQ(rce::html::decode_char_ref("x&amp;", false, out), size_t{0});
  CHECK_EQ(rce::html::decode_char_ref("&#x41", false, out), size_t{5});
  CHECK_STR(out, "&A");

  run_cases("character references in a page", {
      {"&lt;&gt;&amp;&quot;&apos;&nbsp;&copy;&#65;&#x42;&#x1F600;&hellip;&notit;&ampx",
       "<>&\"'\xC2\xA0\xC2\xA9" "AB\xF0\x9F\x98\x80\xE2\x80\xA6\xC2\xACit;&x\n"},
      {"<p>Caf&eacute; &mdash; na&iuml;ve &ldquo;quoted&rdquo; 5&nbsp;km</p>",
       "Caf\xC3\xA9 \xE2\x80\x94 na\xC3\xAFve \xE2\x80\x9Cquoted\xE2\x80\x9D 5\xC2\xA0km\n"},
      // Cut off at the end of the input.
      {"a &am", "a &am\n"},
      {"a &#", "a &#\n"},
      {"a &#x", "a &#x\n"},
      {"a &#12", "a\n"},
      {"a &", "a &\n"},
      {"x &amp", "x &\n"},
  });
}

std::string cleaned(std::string_view s) {
  std::string out;
  rce::html::append_clean(out, s);
  return out;
}

void test_text_cleaning() {
  CHECK_STR(cleaned("plain text\twith\ntabs"), "plain text\twith\ntabs");
  CHECK_STR(cleaned("a\r\nb\rc\r\n\r\nd\r"), "a\nb\nc\n\nd\n");
  CHECK_STR(cleaned("a\fb"), "a b");
  CHECK_STR(cleaned("a\0b"sv), "a\xEF\xBF\xBD" "b");
  CHECK_STR(cleaned("a\x01\x08\x0B\x0E\x1B\x1F\x7F" "b"), "ab");
  CHECK_STR(cleaned("\xC2\x80\xC2\x9B[31m\xC2\x9F\xC2\xA0"), "[31m\xC2\xA0");  // C1 controls go
  CHECK_STR(cleaned("ok \xC3\xA9 \xE2\x82\xAC \xF0\x9F\x98\x80"), "ok \xC3\xA9 \xE2\x82\xAC \xF0\x9F\x98\x80");
  // Each byte that is not UTF-8 becomes U+FFFD: stray continuation, overlong, surrogate, cut short.
  CHECK_STR(cleaned("a\xFF" "b"), "a\xEF\xBF\xBD" "b");
  CHECK_STR(cleaned("\x80"), "\xEF\xBF\xBD");
  CHECK_STR(cleaned("\xC0\xAF"), "\xEF\xBF\xBD\xEF\xBF\xBD");
  CHECK_STR(cleaned("\xED\xA0\x80"), "\xEF\xBF\xBD\xEF\xBF\xBD\xEF\xBF\xBD");
  CHECK_STR(cleaned("x\xE2\x82"), "x\xEF\xBF\xBD\xEF\xBF\xBD");
  CHECK_STR(cleaned("x\xF0\x9F\x98"), "x\xEF\xBF\xBD\xEF\xBF\xBD\xEF\xBF\xBD");
  std::string out;
  rce::html::append_code_point(out, 0x1F600);
  rce::html::append_code_point(out, 0x1B);
  rce::html::append_code_point(out, 0xDFFF);
  rce::html::append_code_point(out, 0x110000);
  CHECK_STR(out, "\xF0\x9F\x98\x80\xEF\xBF\xBD\xEF\xBF\xBD");

  run_cases("text cleaning in a page", {
      {"<p>a\0b</p>"sv, "a\xEF\xBF\xBD" "b\n"sv},
      {"<p>red \x1B[31malert\x07</p>", "red [31malert\n"},
      {"<p>bad \xFF\xFE bytes \xC3</p>", "bad \xEF\xBF\xBD\xEF\xBF\xBD bytes \xEF\xBF\xBD\n"},
      {"<p>one\r\ntwo\fthree</p>", "one two three\n"},
      {"\xEF\xBB\xBF<p>after a byte-order mark</p>", "after a byte-order mark\n"},
      {"<a href=\"/a\x1B" "b\0c\">x</a>"sv, "[x](/ab\xEF\xBF\xBD" "c)\n"sv},
      {"<p\0>x</p\0>y"sv, "xy\n"sv},
  });
  // The base URL is cleaned like everything else that ends up in the output.
  CHECK_STR(md("<a href=\"x\">l</a>", "https://h/\x1B[2J\xFF/"), "[l](https://h/[2J\xEF\xBF\xBD/x)\n");
}

// ---- broken markup ------------------------------------------------------------------------------

void test_tokenizer() {
  run_cases("tokenizer", {
      {"a<!-- x -->b<!---->c<!-->d<!--->e<!-- - -- > --!>f<!-- unterminated <p>g</p>", "abcdef\n"},
      {"<!DOCTYPE html><!doctype html PUBLIC \"-//W3C//DTD\"><?xml version=\"1.0\"?><p>x</p>", "x\n"},
      {"<p><![CDATA[x < y & <b>z</b> &amp;]]> after</p>", "x < y & \\<b>z\\</b> \\&amp; after\n"},
      {"<p><![CDATA[never closed</p>", "never closed\\</p>\n"},
      // Raw text ends only at its own end tag, whatever its case.
      {"<script>if (a</b) \"</p></scrip>\"</SCRIPT >after", "after\n"},
      {"<style>a{}</style ignored=\"x\">after<script></script>!", "after!\n"},
      {"<p>a</p><script>never closed <p>b</p>", "a\n"},
      {"<textarea><p>not shown</p></textarea>shown", "shown\n"},
      // Tag and attribute names in any case, spacing and quoting.
      {"<P>a</P><DIV>b</Div><Br><IMG SRC=x.png ALT=pic>", "a\n\nb\n\n![pic](x.png)\n"},
      {"<p\n  class=\"x\"\n>a</p\n>", "a\n"},
      {"<p class=x/>a</p>", "a\n"},
      {"<p =weird ===>a</p>", "a\n"},
      {"<img src=\"a>b.png\" alt='it''s'>", "![it](a%3Eb.png)\n"},
      {"<a href=\"/x\"title=\"t\">glued</a>", "[glued](/x)\n"},
      // A "<" that starts nothing is text.
      {"a < b and 1<2 and <3 and < and <>", "a < b and 1<2 and <3 and < and <>\n"},
      {"x</>y</ comment>z", "xyz\n"},
      {"</p>stray</div></span></table></li>ends", "strayends\n"},
      // An unknown element is transparent; written self-closing it has no content.
      {"<my-widget>inside</my-widget> <x-icon/>after", "inside after\n"},
      // Cut off at the end of the input: the unfinished tag is dropped.
      {"<p>text<a href=\"x", "text\n"},
      {"<p>text<a href=", "text\n"},
      {"<p>text</p", "text\n"},
      {"<p>text<", "text\\<\n"},
      {"<p>text</", "text\\</\n"},
      {"<p>text<!-", "text\n"},
      {"<p>text<b", "text\n"},
  });
}

void test_tree_builder() {
  run_cases("tree builder", {
      {"<p>a<p>b<p>c", "a\n\nb\n\nc\n"},
      {"<p>a<div>b</div>c", "a\n\nb\n\nc\n"},
      {"<p>a<ul><li>b</ul>c", "a\n\n- b\n\nc\n"},
      {"<p>a<h2>b</h2>c", "a\n\n## b\n\nc\n"},
      {"<h1>a<h2>b</h3>c", "# a\n\n## b\n\nc\n"},
      {"<dl><dt>a<dd>b<dt>c<dd>d</dl>e", "a\n\nb\n\nc\n\nd\n\ne\n"},
      {"<select><option>a<option>b<optgroup><option>c</select>x", "x\n"},
      // Formatting closed out of order, or never.
      {"<p><b>bold <i>both</b> plain</i> end</p>", "**bold *both*** plain end\n"},
      {"<p>c<b>bold<p>next</b> <i>it", "c**bold**\n\nnext *it*\n"},
      {"<b>never closed<p>para</p>", "**never closed**\n\n**para**\n"},
      // An end tag does not reach out of the table cell it is in.
      {"<div><table><tr><td>a</div>b</td><td>c</td></tr></table>d</div>", "| ab | c |\n| --- | --- |\n\nd\n"},
      {"<ul><li>a<table><tr><td>x</li>y</td><td>z</td></tr></table></li><li>b</li></ul>",
       "- a\n\n  | xy | z |\n  | --- | --- |\n- b\n"},
      {"<table><tr><td>a</td><td>b</td></table>after", "| a | b |\n| --- | --- |\n\nafter\n"},
      // <html>, <head> and <body> may be missing, repeated or misplaced.
      {"<body><p>a</p></body></html><p>b</p><body><html><p>c</p>", "a\n\nb\n\nc\n"},
      {"<head><title>T</title><p>in head</p>", "# T\n\nin head\n"},
  });
  // Deeper than the nesting limit, elements are not opened: their text stays, in order, as part
  // of the element at the limit. A block still starts a new paragraph there, inline markup is
  // lost, and the end tags still pair up.
  const size_t limit = rce::html::kMaxDepth;
  CHECK_STR(md(repeat("<div>", limit - 1) + "<b>bold</b>" + repeat("</div>", limit - 1) + "<p>y</p>"),
            "**bold**\n\ny\n");
  CHECK_STR(md(repeat("<div>", limit) + "<b>plain</b>" + repeat("</div>", limit) + "<p>y</p>"), "plain\n\ny\n");
  CHECK_STR(md(repeat("<section>", 2000) + "<p>a<b>b</b></p><p>c</p>" + repeat("</section>", 2000) + "<p>after</p>"),
            "ab\n\nc\n\nafter\n");
}

// ---- whole pages --------------------------------------------------------------------------------

constexpr std::string_view kArticlePage = R"html(<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>The Quiet Art of Small Tools &ndash; Example Journal</title>
<link rel="stylesheet" href="/site.css">
<style>body { font: 16px/1.5 serif; } .hero > img { width: 100% }</style>
<script>window.dataLayer = window.dataLayer || []; if (a < b) { track("<p>not markup</p>"); }</script>
</head>
<body class="post">
<header class="site">
  <a href="/">Example Journal</a>
  <nav><ul><li><a href="/archive">Archive</a></li><li><a href="/about">About</a></li></ul></nav>
</header>
<main>
<article>
  <h1>The Quiet Art of Small Tools</h1>
  <p class="byline">By <a href="/authors/mira">Mira Okafor</a> &middot; <time datetime="2024-03-09">March 9, 2024</time></p>
  <p>Most software is <em>too big</em> to hold in your head. A small tool does
     <strong>one thing</strong>, and you can read all of it in an afternoon &mdash;
     which is the whole point.</p>
  <figure>
    <img src="images/bench.jpg" alt="A workbench with hand tools">
    <figcaption>The bench, before the rewrite.</figcaption>
  </figure>
  <h2>Three rules</h2>
  <ol>
    <li>Do one thing.</li>
    <li>Say what you did:
      <ul>
        <li>on success, nothing;</li>
        <li>on failure, <code>exit 1</code> and a reason.</li>
      </ul>
    </li>
    <li>Leave the rest to <a href="https://en.wikipedia.org/wiki/Pipeline_(Unix)">pipes</a>.</li>
  </ol>
  <blockquote>
    <p>Perfection is achieved not when there is nothing more to add,<br>
    but when there is nothing left to take away.</p>
    <p>&mdash; Antoine de Saint-Exup&eacute;ry</p>
  </blockquote>
  <p>Read the <a href="../2023/unix-philosophy.html#rules">earlier piece</a> or
     <a href="mailto:mira@example.org">write to me</a>.</p>
  <hr>
  <p><small>Filed under <a href="/tags/tools">tools</a>, <a href="/tags/craft">craft</a>.</small></p>
</article>
<aside class="related"><h2>Related</h2><ul><li><a href="/p/1">Another post</a></li></ul></aside>
</main>
<footer><p>&copy; 2024 Example Journal</p><form action="/subscribe"><input type="email" name="e"><button>Subscribe</button></form></footer>
<script src="/app.js"></script>
</body>
</html>
)html";

constexpr std::string_view kArticleMarkdown =
    "# The Quiet Art of Small Tools \xE2\x80\x93 Example Journal\n"
    "\n"
    "# The Quiet Art of Small Tools\n"
    "\n"
    "By [Mira Okafor](https://journal.example.org/authors/mira) \xC2\xB7 March 9, 2024\n"
    "\n"
    "Most software is *too big* to hold in your head. A small tool does **one thing**, and you can read all of it "
    "in an afternoon \xE2\x80\x94 which is the whole point.\n"
    "\n"
    "![A workbench with hand tools](https://journal.example.org/2024/images/bench.jpg)\n"
    "\n"
    "The bench, before the rewrite.\n"
    "\n"
    "## Three rules\n"
    "\n"
    "1. Do one thing.\n"
    "2. Say what you did:\n"
    "   - on success, nothing;\n"
    "   - on failure, `exit 1` and a reason.\n"
    "3. Leave the rest to [pipes](https://en.wikipedia.org/wiki/Pipeline_(Unix)).\n"
    "\n"
    "> Perfection is achieved not when there is nothing more to add,\n"
    "> but when there is nothing left to take away.\n"
    ">\n"
    "> \xE2\x80\x94 Antoine de Saint-Exup\xC3\xA9ry\n"
    "\n"
    "Read the [earlier piece](https://journal.example.org/2023/unix-philosophy.html#rules) or "
    "[write to me](mailto:mira@example.org).\n"
    "\n"
    "---\n"
    "\n"
    "Filed under [tools](https://journal.example.org/tags/tools), [craft](https://journal.example.org/tags/craft).\n"
    "\n"
    "## Related\n"
    "\n"
    "- [Another post](https://journal.example.org/p/1)\n";

void test_article_page() {
  CHECK_STR(md(kArticlePage, "https://journal.example.org/2024/small-tools.html"), kArticleMarkdown);
}

// A documentation page with no <main>: the site header, the sidebar and the footer are page
// furniture inside a wrapper div.
constexpr std::string_view kDocsPage = R"html(<html><head><title>Configuration</title>
<meta name="generator" content="docgen 3.1">
</head>
<body>
<div class="wrapper">
<header><a href="/">tinyq</a> <input type="search" placeholder="Search docs"></header>
<nav class="sidebar"><ul><li><a href="install.html">Install</a></li><li><a href="config.html">Configuration</a></li></ul></nav>
<div class="content">
<h1>Configuration</h1>
<p>tinyq reads <code>tinyq.toml</code> from the working directory. Every key has a default, so an empty file is valid.</p>
<h2 id="quick-start">Quick start<a class="anchor" href="#quick-start"></a></h2>
<pre><code class="language-bash">$ tinyq init
$ tinyq run --workers 4 \
    --queue default
</code></pre>
<h2>Options</h2>
<table>
<thead><tr><th>Key</th><th>Type</th><th>Default</th><th>Meaning</th></tr></thead>
<tbody>
<tr><td><code>workers</code></td><td>integer</td><td>4</td><td>Number of worker threads</td></tr>
<tr><td><code>retry</code></td><td>string</td><td><code>"exp|linear"</code></td><td>Back-off: <em>exp</em> or <em>linear</em></td></tr>
<tr><td><code>timeout_ms</code></td><td>integer</td><td>30000</td><td></td></tr>
</tbody>
</table>
<h2>Handlers</h2>
<p>A handler is a function from a job to a <code>Result&lt;(), Error&gt;</code>:</p>
<pre class="lang-rust">fn handle(job: &amp;Job) -&gt; Result&lt;(), Error&gt; {
    let text = format!("`{}`", job.id);

    println!("{text}");
    Ok(())
}</pre>
<div class="note"><p><strong>Note:</strong> handlers must be <code>Send + Sync</code>.</p></div>
<ol>
<li>Write the handler.</li>
<li>Register it:
<pre><code>q.register("mail", handle);</code></pre>
</li>
<li>See <a href="../v1/migrate.html">migrating from v1</a>.</li>
</ol>
</div>
<footer>Built with <a href="https://example.com/gen">gen</a>.</footer>
</div>
</body></html>
)html";

constexpr std::string_view kDocsMarkdown =
    "# Configuration\n"
    "\n"
    "tinyq reads `tinyq.toml` from the working directory. Every key has a default, so an empty file is valid.\n"
    "\n"
    "## Quick start\n"
    "\n"
    "```bash\n"
    "$ tinyq init\n"
    "$ tinyq run --workers 4 \\\n"
    "    --queue default\n"
    "```\n"
    "\n"
    "## Options\n"
    "\n"
    "| Key | Type | Default | Meaning |\n"
    "| --- | --- | --- | --- |\n"
    "| `workers` | integer | 4 | Number of worker threads |\n"
    "| `retry` | string | `\"exp\\|linear\"` | Back-off: *exp* or *linear* |\n"
    "| `timeout_ms` | integer | 30000 | |\n"
    "\n"
    "## Handlers\n"
    "\n"
    "A handler is a function from a job to a `Result<(), Error>`:\n"
    "\n"
    "```rust\n"
    "fn handle(job: &Job) -> Result<(), Error> {\n"
    "    let text = format!(\"`{}`\", job.id);\n"
    "\n"
    "    println!(\"{text}\");\n"
    "    Ok(())\n"
    "}\n"
    "```\n"
    "\n"
    "**Note:** handlers must be `Send + Sync`.\n"
    "\n"
    "1. Write the handler.\n"
    "2. Register it:\n"
    "\n"
    "   ```\n"
    "   q.register(\"mail\", handle);\n"
    "   ```\n"
    "3. See [migrating from v1](https://tinyq.example.dev/docs/v1/migrate.html).\n";

void test_docs_page() {
  CHECK_STR(md(kDocsPage, "https://tinyq.example.dev/docs/v2/config.html"), kDocsMarkdown);
}

// The header promises that every function is thread-safe: the same pages converted from several
// threads at once come out the same (and a thread sanitizer build has nothing to report).
void test_threads() {
  std::vector<int> wrong(8, 0);
  std::vector<std::thread> threads;
  for (size_t t = 0; t < wrong.size(); t++) {
    threads.emplace_back([&wrong, t] {
      for (int i = 0; i < 20; i++) {
        if (md(kArticlePage, "https://journal.example.org/2024/small-tools.html") != kArticleMarkdown) wrong[t]++;
        if (md(kDocsPage, "https://tinyq.example.dev/docs/v2/config.html") != kDocsMarkdown) wrong[t]++;
      }
    });
  }
  for (std::thread& thread : threads) thread.join();
  for (const int count : wrong) CHECK_EQ(count, 0);
}

// ---- what every output must satisfy -------------------------------------------------------------

bool valid_utf8(std::string_view s) {
  const auto* p = reinterpret_cast<const uint8_t*>(s.data());
  const auto* const end = p + s.size();
  while (p < end) {
    const rce::Decoded d = rce::utf8_decode(p, end);
    if (!d.valid) return false;
    p += d.len;
  }
  return true;
}

// The first rule `markdown` breaks, or null: valid UTF-8, no control characters, no line ending
// in a space, no three blank lines in a row, no blank line first or last, one final newline.
const char* broken_rule(std::string_view markdown) {
  if (markdown.empty()) return nullptr;
  if (!valid_utf8(markdown)) return "not UTF-8";
  if (markdown.back() != '\n') return "no final newline";
  size_t blank_run = 0;
  size_t pos = 0;
  bool first = true;
  while (pos < markdown.size()) {
    const size_t end = markdown.find('\n', pos);
    const std::string_view line = markdown.substr(pos, end - pos);
    for (const char c : line) {
      const unsigned char b = static_cast<unsigned char>(c);
      if ((b < 0x20 && b != '\t') || b == 0x7F) return "control character";
    }
    const bool blank = line.find_first_not_of(" \t") == std::string_view::npos;
    if (!line.empty() && (line.back() == ' ' || line.back() == '\t')) return "trailing whitespace";
    blank_run = blank ? blank_run + 1 : 0;
    if (blank_run >= 3) return "three blank lines";
    if (blank && first) return "blank first line";
    if (blank && end + 1 == markdown.size()) return "blank last line";
    first = false;
    pos = end + 1;
  }
  return nullptr;
}

void check_sane(const char* what, std::string_view html, const char* base = nullptr) {
  const Converted c = convert(html, base);
  check_count++;
  const char* rule = c.status == RCE_OK ? broken_rule(c.text) : "did not return RCE_OK";
  if (rule != nullptr) {
    check_failures++;
    std::fprintf(stderr, "FAIL %s: %s\n  html: %s\n  got:  %s\n", what, rule, visible(html.substr(0, 600)).c_str(),
                 visible(std::string_view(c.text).substr(0, 600)).c_str());
  }
}

void test_output_rules() {
  CHECK(broken_rule("a\n\n\nb\n") == nullptr);
  CHECK(broken_rule("a\n\n\n\nb\n") != nullptr);
  CHECK(broken_rule("a \nb\n") != nullptr);
  CHECK(broken_rule("a\xFF\n") != nullptr);
  CHECK(broken_rule("a\n\n") != nullptr);
  // Blank lines never pile up, however the page spaces things.
  CHECK_STR(md("<p>a</p><br><br><br><div><br></div><p></p><hr><br><br><p>b</p>"), "a\n\n---\n\nb\n");
  CHECK_STR(md("<pre>a\n\n\n\n\n\n\n\nb</pre><pre>\n\n\n</pre><pre>c</pre>"), "```\na\n\n\nb\n```\n\n```\nc\n```\n");
  CHECK_STR(md("<ul><li><pre>x\n \n \n \n \ny</pre></li></ul>"), "- ```\n  x\n\n\n  y\n  ```\n");
  // Every cut of a real page is still a page.
  for (size_t cut = 0; cut <= kArticlePage.size(); cut++) {
    check_sane("truncated article", kArticlePage.substr(0, cut), "https://journal.example.org/2024/x.html");
  }
  for (size_t cut = 0; cut <= kDocsPage.size(); cut += 3) check_sane("truncated docs", kDocsPage.substr(0, cut));
}

// ---- hostile sizes and shapes -------------------------------------------------------------------

// Convert `html`, expect `want` (or only success when `want` is null), and insist on a time limit
// loose enough for a sanitizer build on a busy machine but far below anything quadratic.
void check_fast(const char* what, const std::string& html, const char* want) {
  const auto start = std::chrono::steady_clock::now();
  const Converted c = convert(html);
  const double took = seconds_since(start);
  check_count++;
  const bool right = c.status == RCE_OK && (want == nullptr || c.text == want) && broken_rule(c.text) == nullptr;
  if (!right || took > 10.0) {
    check_failures++;
    std::fprintf(stderr, "FAIL %s: status %d, %.2f s, %zu bytes in, %zu out, starts %s\n", what, c.status, took,
                 html.size(), c.text.size(), visible(std::string_view(c.text).substr(0, 200)).c_str());
  }
}

void test_deep_nesting() {
  const size_t n = 100'000;
  check_fast("nested div", repeat("<div>", n) + "deep" + repeat("</div>", n), "deep\n");
  check_fast("nested div, never closed", repeat("<div>", n) + "deep", "deep\n");
  check_fast("nested span", repeat("<span>", n) + "deep" + repeat("</span>", n), "deep\n");
  check_fast("nested unknown", repeat("<x-y a=\"1\">", n) + "deep", "deep\n");
  check_fast("nested em", repeat("<em>", n) + "deep" + repeat("</em>", n), "*deep*\n");
  check_fast("nested b and i", repeat("<b><i>", n / 2) + "deep" + repeat("</i></b>", n / 2), "***deep***\n");
  check_fast("nested p", repeat("<p>", n) + "deep", "deep\n");
  check_fast("nested links", repeat("<a href=\"/x\">", n) + "deep", "[deep](/x)\n");
  check_fast("nested headings", repeat("<h2>", n) + "deep", "## deep\n");
  check_fast("nested pre", repeat("<pre>", n) + "deep", "```\ndeep\n```\n");
  check_fast("nested code", repeat("<code>", n) + "deep", "`deep`\n");

  // Quotes and lists stop adding a prefix at kMaxIndent, so no line grows without bound.
  const std::string quotes = repeat("> ", rce::html::kMaxIndent) + "deep\n";
  check_fast("nested blockquote", repeat("<blockquote>", n) + "deep" + repeat("</blockquote>", n), quotes.c_str());
  const std::string items = repeat("- ", rce::html::kMaxIndent) + "deep\n";
  check_fast("nested lists", repeat("<ul><li>", n / 2) + "deep" + repeat("</li></ul>", n / 2), items.c_str());
  check_fast("items without lists", repeat("<li>", n) + "deep", "- deep\n");

  check_fast("nested tables", repeat("<table><tr><td>", n / 3) + "deep" + repeat("</td></tr></table>", n / 3), "deep\n");
  check_fast("nested tables, no rows", repeat("<table>", n) + "deep", "deep\n");
  check_fast("one row, many cells", "<table><tr>" + repeat("<td>", n) + "deep</table>", "deep\n");
  check_fast("mixed nesting", repeat("<div><ul><li><blockquote><table><tr><td><b><a href=x>", n / 9) + "deep", nullptr);
  check_fast("stray end tags", repeat("</div></p></li></td></b></x>", n) + "deep", "deep\n");
}

void test_hostile_shapes() {
  const size_t n = 200'000;
  // Each of these would be quadratic if a search ever restarted from an earlier position.
  check_fast("many comments", repeat("<!---->a<!-- -- -->", n), nullptr);
  check_fast("comment starts", repeat("<!--", n), "");
  check_fast("dashes in a comment", "<!--" + repeat("-", 4 * n) + "x", "");
  check_fast("cdata starts", repeat("<![CDATA[", n), nullptr);
  check_fast("open quotes", repeat("<a href=\"", n), "");
  check_fast("less-than signs", repeat("<", 4 * n), nullptr);
  check_fast("end tag starts", repeat("</", 2 * n), nullptr);
  check_fast("ampersands", repeat("&", 4 * n), nullptr);
  check_fast("numeric reference starts", repeat("&#", 2 * n), nullptr);
  check_fast("one endless number", "&#" + repeat("9", 4 * n), "\xEF\xBF\xBD\n");
  check_fast("long entity-like names", repeat("&" + repeat("a", 40) + " ", n / 10), nullptr);
  check_fast("unclosed titles", repeat("<title>", n), nullptr);
  check_fast("unclosed scripts", repeat("<script>", n) + "</scrip", "");
  check_fast("many attributes", "<a " + repeat("x=\"1\" ", n) + "href=\"/y\">t</a>", "[t](/y)\n");
  check_fast("one long tag name", "<" + repeat("a", 4 * n) + ">x", "x\n");
  check_fast("empty rows", "<table>" + repeat("<tr>", n) + "</table>x", "x\n");
  check_fast("many rows", "<table>" + repeat("<tr><td>a<td>b", n / 4) + "</table>", nullptr);
  check_fast("many links", repeat("<a href=\"../x?y#z\">l</a> ", n / 4), nullptr);
  check_fast("emphasis soup", repeat("<b>a<i>b</b>c</i>", n / 4), nullptr);
  check_fast("line breaks", repeat("<br>", n) + "x" + repeat("<br>", n), "x\n");
  check_fast("rules", repeat("<hr>", 1000), (repeat("---\n\n", 999) + "---\n").c_str());
  check_fast("specials", repeat("*_`[]()<>#+-=~\\&:|! ", n / 4), nullptr);
  check_fast("binary", repeat("\x00\x01\xFF\xFE\x80<\xC3>\xE2\x82&\xF0"sv, n / 4), nullptr);
}

void test_large_page() {
  std::string html = "<!DOCTYPE html><html><head><title>Big</title></head><body><main>";
  size_t sections = 0;
  while (html.size() < (size_t{5} << 20)) {
    const std::string id = std::to_string(sections++);
    html += "<section><h2>Section " + id + "</h2>\n<p>Paragraph with <a href=\"/item/" + id +
            "?a=1&amp;b=2\">a link</a>, <em>emphasis</em>, <strong>strong text</strong> and "
            "<code>inline_code()</code>. Caf&eacute; &mdash; na&iuml;ve &#x1F600;.</p>\n"
            "<ul><li>first</li><li>second<ol><li>nested</li></ol></li></ul>\n"
            "<pre><code class=\"language-c\">int main(void) {\n    return 0;\n}\n</code></pre>\n"
            "<table><tr><th>k</th><th>v</th></tr><tr><td>a|b</td><td>" + id + "</td></tr></table>\n"
            "<blockquote><p>quote " + id + "</p></blockquote></section>\n";
  }
  html += "</main></body></html>";

  const auto start = std::chrono::steady_clock::now();
  const Converted c = convert(html, "https://big.example/base/");
  const double took = seconds_since(start);
  std::fprintf(stderr, "     5 MiB page: %zu bytes in, %zu out, %.3f s\n", html.size(), c.text.size(), took);
  CHECK_EQ(c.status, RCE_OK);
  CHECK(took < 10.0);
  CHECK(broken_rule(c.text) == nullptr);
  const std::string_view first =
      "# Big\n\n## Section 0\n\nParagraph with [a link](https://big.example/item/0?a=1&b=2), *emphasis*, "
      "**strong text** and `inline_code()`. Caf\xC3\xA9 \xE2\x80\x94 na\xC3\xAFve \xF0\x9F\x98\x80.\n\n"
      "- first\n- second\n  1. nested\n\n```c\nint main(void) {\n    return 0;\n}\n```\n\n"
      "| k | v |\n| --- | --- |\n| a\\|b | 0 |\n\n> quote 0\n\n## Section 1\n";
  CHECK_STR(c.text.substr(0, first.size()), first);
  size_t headings = 0;
  for (size_t at = c.text.find("\n## Section "); at != std::string::npos; at = c.text.find("\n## Section ", at + 1)) {
    headings++;
  }
  CHECK_EQ(headings, sections);
  CHECK(c.text.ends_with("> quote " + std::to_string(sections - 1) + "\n"));
}

bool parses(std::string_view html, size_t max_nodes) {
  try {
    return !rce::html::parse(html, max_nodes).nodes.empty();
  } catch (const rce::html::LimitExceeded&) {
    return false;
  }
}

void test_limits() {
  // Output: a long base URL repeated in every link passes 64 MiB from a small page.
  const std::string base = "https://h/" + repeat("a", 60'000) + "/";
  const std::string links = repeat("<a href=\"x\">l</a>\n", 1200);
  Converted c = convert(links, base.c_str());
  CHECK_EQ(c.status, RCE_E_LIMIT);
  CHECK_STR(c.text, "");
  c = convert(repeat("<a href=\"x\">l</a>\n", 10), base.c_str());
  CHECK_EQ(c.status, RCE_OK);
  CHECK(c.text.size() > 600'000);

  CHECK_STR(rce_status_str(RCE_E_LIMIT), "limit exceeded");

  // Nodes: the tree stops growing at its limit, counting the root, text nodes and the elements
  // too deep to be opened. The public call allows eight million; the same check with a small
  // number is tried here, since filling the real one takes a quarter of a gigabyte.
  CHECK(parses(repeat("<br>", 100), 101));
  CHECK(!parses(repeat("<br>", 100), 100));
  CHECK(parses("<p>a<b>b</b></p>", 5));
  CHECK(!parses("<p>a<b>b</b></p>", 4));
  CHECK(!parses(repeat("<i>", 5000), 3000));
  CHECK(parses(repeat("<i>", 5000), 5001));
}

// ---- fuzz ---------------------------------------------------------------------------------------

struct Rng {
  uint64_t state;
  uint32_t next() {  // xorshift64*: the same sequence on every machine
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    return static_cast<uint32_t>((state * 0x2545F4914F6CDD1DULL) >> 32);
  }
  uint32_t below(uint32_t n) { return next() % n; }
};

constexpr std::string_view kSoup[] = {
    "<div>", "</div>", "<p>", "</p>", "<span>", "</span>", "<b>", "</b>", "<i>", "</i>", "<em>", "</strong>",
    "<del>", "</del>", "<a href=\"/x y\">", "<a href='../z?q=1#f'>", "<a href=javascript:x>", "<a>", "</a>",
    "<h1>", "</h1>", "<h3>", "</h2>", "<ul>", "</ul>", "<ol start=7>", "</ol>", "<li>", "</li>", "<dl>", "<dt>",
    "<dd>", "</dl>", "<blockquote>", "</blockquote>", "<pre>", "</pre>", "<pre class=\"lang-x\">", "<code>",
    "<code class=language-y>", "</code>", "<table>", "</table>", "<thead>", "<tbody>", "</tbody>", "<tr>", "</tr>",
    "<td>", "</td>", "<th colspan=3>", "</th>", "<caption>", "</caption>", "<br>", "<br/>", "</br>", "<hr>",
    "<img src=\"a b.png\" alt=\"[x]\">", "<img src=data:x>", "<img>", "<main>", "</main>", "<article>",
    "</article>", "<section>", "<nav>", "</nav>", "<header>", "</header>", "<footer>", "<aside>", "</aside>",
    "<script>", "</script>", "<style>", "</style>", "<title>", "</title>", "<textarea>", "</textarea>",
    "<noscript>", "</noscript>", "<template>", "</template>", "<svg>", "</svg>", "<iframe>", "</iframe>",
    "<select>", "<option>", "</select>", "<button>", "</button>", "<input value=x>", "<form>", "</form>",
    "<base href=\"http://b/c/\">", "<html>", "<head>", "</head>", "<body>", "</body>", "</html>", "<x-y>",
    "</x-y>", "<x/>", "<!--", "-->", "<!---->", "<!DOCTYPE html>", "<![CDATA[", "]]>", "<?pi?>", "</>", "<",
    ">", "</", "<a href=\"", "<p class=", "='", "\"", "'", "=", "/", "&amp;", "&lt;", "&nbsp;", "&#65;",
    "&#x1F600;", "&#0;", "&#xD800;", "&copy", "&am", "&#", "&#x", "&", ";", " ", "  ", "\n", "\n\n", "\t",
    "\r\n", "text", "word ", "a", "1. ", "- ", "# ", "> ", "* ", "_x_", "**", "`", "```", "~~", "[", "]", "(",
    ")", "](", "|", "\\", "---", "===", "+ ", ":", "!", "http://u/v", "\xC3\xA9", "\xE2\x82\xAC",
    "\xF0\x9F\x98\x80", "\xC2\xA0", "\xFF", "\xC3", "\xE2\x82", "\x1B[1m", "\x7F",
};

void test_fuzz() {
  Rng rng{0x9E3779B97F4A7C15ULL};
  const uint32_t pieces = static_cast<uint32_t>(std::size(kSoup));
  size_t bytes = 0;
  for (int round = 0; round < 4000; round++) {
    std::string html;
    const uint32_t length = rng.below(round % 50 == 0 ? 3000 : 120);
    for (uint32_t i = 0; i < length; i++) {
      const uint32_t pick = rng.below(100);
      if (pick < 90) {
        html += kSoup[rng.below(pieces)];
      } else if (pick < 97) {
        html += static_cast<char>(rng.below(256));  // any byte at all, NUL included
      } else {
        html += repeat(kSoup[rng.below(pieces)], 1 + rng.below(40));
      }
    }
    bytes += html.size();
    check_sane("tag soup", html, round % 3 == 0 ? "https://fuzz.example/a/b?c#d" : nullptr);
  }
  // Pure noise, and noise wrapped in the two elements that keep whitespace and text as they are.
  for (int round = 0; round < 500; round++) {
    std::string noise;
    const uint32_t length = rng.below(600);
    for (uint32_t i = 0; i < length; i++) noise += static_cast<char>(rng.below(256));
    bytes += noise.size();
    check_sane("noise", noise);
    check_sane("noise in pre", "<pre>" + noise);
    check_sane("noise in a cell", "<table><tr><td>" + noise + "<td>x");
  }
  std::fprintf(stderr, "     fuzz: %zu bytes of input\n", bytes);
}

}  // namespace

int main() {
  RUN(test_api);
  RUN(test_input_limit);
  RUN(test_drops);
  RUN(test_main_and_article);
  RUN(test_page_furniture);
  RUN(test_headings);
  RUN(test_paragraphs_and_whitespace);
  RUN(test_line_breaks_and_rules);
  RUN(test_emphasis);
  RUN(test_inline_code);
  RUN(test_links);
  RUN(test_url_resolution);
  RUN(test_images);
  RUN(test_lists);
  RUN(test_blockquotes);
  RUN(test_code_blocks);
  RUN(test_tables);
  RUN(test_escaping);
  RUN(test_title);
  RUN(test_character_references);
  RUN(test_text_cleaning);
  RUN(test_tokenizer);
  RUN(test_tree_builder);
  RUN(test_article_page);
  RUN(test_docs_page);
  RUN(test_threads);
  RUN(test_output_rules);
  RUN(test_deep_nesting);
  RUN(test_hostile_shapes);
  RUN(test_large_page);
  RUN(test_limits);
  RUN(test_fuzz);
  return check_done();
}
