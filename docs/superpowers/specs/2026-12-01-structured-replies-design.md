# Structured replies on answer cards

## Why

The user, 2026-12-01, on D-1534: "I want answers neatly formatted. this texts
are hard to read. technical data should be structured like markdown."

The session's reply on D-1534 was written as a lead line, a bulleted list with
bold labels and a recommendation. The deck showed it as one wrapped paragraph:
`- **Description …` mid-sentence. Cause: `Doc::discuss` runs every Discussion
entry through `one_line`, which turns all whitespace, line breaks included, into
single spaces, because the store keeps one entry per `- HH:MM who: text` line.
The deck's thread already renders each entry with `markdown::render`; it never
sees a line break to render.

## Goals

- A reply (or follow-up) keeps its line breaks on disk and in `list --json`, so
  paragraphs, bullets, numbered lists, code blocks and tables reach the deck.
- The deck renders what agents actually write: add numbered lists, nested
  bullets and simple pipe tables to `markdown.rs`; put a blank line between
  thread entries.
- Telegram sends replies with the same formatting as card context (HTML), not
  as plain text.
- Agents are told to write replies and answer cards as structured Markdown
  (`reply`, `tell_user` descriptions).

Non-goals: a full CommonMark renderer; changing how questions, options or
prompt-line messages are stored (a prompt message keeps joining its lines,
because spacing there can be part of a file path).

## Approaches

1. **Indented continuation lines (chosen).** An entry is its `- HH:MM who:`
   line plus following lines indented by two spaces (blank lines inside an
   entry stay blank). It is still valid Markdown (a list item with a body),
   old files parse unchanged, and an indented `## ` can never be read as a new
   section.
2. **Escape newlines as `\n` in the one line.** Smallest parser change, but
   the card files stop being readable Markdown, and every reader must unescape.
3. **One file section per entry (`### 10:41 session`).** Most readable on
   disk, but a new format every reader (dotfiles mods via `list --json`, the
   Telegram bot, the old `discussion` parser) must learn, and headings inside a
   reply would need demoting.

## Design

- Store: `Doc::discuss` keeps line breaks: trims the text, trims each line's
  end, collapses runs of blank lines to one, and writes lines after the first
  indented by two spaces. `discussion()` starts an entry only at a column-0
  `- HH:MM who: ` line; an indented or blank line belongs to the entry before
  it (trailing blank lines dropped). Single-line entries are byte-identical to
  today.
- `ask` (the user's follow-up from CLI or Telegram) and `reply` both go
  through it. Event summaries stay one line.
- Deck: `markdown::render` learns `1. ` lists (number kept, body indented
  under it), leading-space nesting for `- `/`* `/numbered items, and pipe
  tables (columns padded to their widest cell, header bold, `|---|` row
  dropped; a table wider than the card falls back to one wrapped line per
  row). Thread entries get a blank line between them.
- Telegram: replies forwarded under a card go out as HTML from
  `md_to_html`, which turns `- ` into `• ` and tables into a `<pre>` block;
  the existing plain-text retry covers a refusal.
- MCP: the `reply` and `tell_user` descriptions ask for Markdown: the answer
  in the first line, then short paragraphs or `- ` bullets, `code` for names,
  ids and commands, fenced blocks for commands, a table for side-by-side data.

## Left to the builder

Helper names, exact table fallback width rule, test layout.
