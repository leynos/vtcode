# Terminal Colour Guidelines

Diapason implements terminal colour standards for accessibility, portability,
and user preference compliance.

## Standards Implemented

### NO_COLOR Standard

Diapason respects the [NO_COLOR standard](https://no-color.org/):

- When `NO_COLOR` environment variable is set (and not empty), ANSI colour
  output is suppressed
- The `--no-colour` CLI flag (with `--no-color` retained as an alias) also
  disables colour output
- User configuration can override `NO_COLOR` per the standard

<!-- tested-example: terminal-colour-disable -->
```bash
# Disable colours via environment
NO_COLOR=1 diapason

# Disable colours via CLI flag
diapason --no-colour
```

## Light and dark detection

Diapason detects the terminal colour scheme for diffs and startup prompts from:

1. the `COLORFGBG` environment variable (rxvt, xterm and many others);
2. `TERM_PROGRAM` heuristics (iTerm2, Ghostty, Apple Terminal); and
3. otherwise, a dark default.

The `[ui]` settings for minimum contrast, bold-is-bright, safe colours and
colour scheme mode belonged to the retired terminal interface. Existing values
still load and have no effect.

## Available Themes

Diapason includes light and dark themes:

| Theme                | Mode  | Description                  |
| -------------------- | ----- | ---------------------------- |
| ciapre               | Dark  | Default warm amber theme     |
| ciapre-dark          | Dark  | Alternative warm amber theme |
| ciapre-blue          | Dark  | Blue variant of Ciapre       |
| ansi-classic         | Dark  | Classic ANSI palette         |
| vitesse-black        | Dark  | Pure black background        |
| vitesse-dark         | Dark  | Dark gray background         |
| vitesse-dark-soft    | Dark  | Softer dark background       |
| vitesse-light        | Light | White background             |
| vitesse-light-soft   | Light | Cream background             |
| catppuccin-latte     | Light | Pastel light theme           |
| catppuccin-frappe    | Dark  | Muted dark theme             |
| catppuccin-macchiato | Dark  | Rich dark theme              |
| catppuccin-mocha     | Dark  | Deep dark theme              |

## References

- [NO_COLOR Standard](https://no-color.org/)
- [Ghostty minimum-contrast](https://ghostty.org/docs/config/reference#minimum-contrast)
- [Terminal Colours Research](https://blog.xoria.org/terminal-colors/)
- [WCAG 2.1 Contrast Requirements](https://www.w3.org/WAI/WCAG21/Understanding/contrast-minimum.html)
