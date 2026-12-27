# Contributing to machopo

Thank you for your interest in machopo! Issues are open to everyone: a bug
that you ran into, a site that doesn't work, a feature that you miss. Each of
them helps.

Pull requests aren't open to everyone yet. machopo is still young and changes
quickly, and there are few of us to review them. If you have a fix in mind,
tell us about it in an issue, and we'll take it from there.

Write in English or Chinese. The documentation is in Traditional Chinese; a
machine translation of it will do. Everyone who takes part keeps to the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Reporting a bug

See first whether it is known: search the
[issues](https://github.com/machopo/machopo/issues), and
`docs/limitations.md`, which lists what machopo doesn't do yet. Then open an
issue, one for each bug, with:

- **A page that shows it.** Best is a small HTML file with nothing in it that
  the bug doesn't need; otherwise the URL, and what to do there.
- **What happens, and what should.** Say what Chrome, Firefox or Safari does
  with the same page, or which part of a specification asks for it.
- **Where it happens**: the commit (`git rev-parse HEAD`), the operating
  system and its version, and the GPU if something is drawn wrong. Say then
  whether it is also wrong with the environment variable
  `MACHOPO_GPU_ADAPTER=cpu`.
- **What machopo printed**, if it crashed or a page doesn't load. `RUST_LOG`
  has it print more (`cargo run -- --help`).

A page that you post may become one of machopo's tests, under its licenses
(`README.md`). Don't post what you may not share, or what is private in a
page or a log.

AI tools are fine to use, but see for yourself that what you report happens.

## Security

Don't open an issue for something that a page could attack its visitors with.
[Report it privately](https://github.com/machopo/machopo/security/advisories/new)
instead, with the same details.

## Discussion

Ideas, questions and help with building are welcome on
[Discord](https://discord.gg/CwTkBx48kg). For a feature that you miss, an
issue is good too: say which sites need it, and for what.
