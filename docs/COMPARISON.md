# manim-rust vs Manim Community (Python)

manim-rust is a **rewrite**, not a port or a binding. It follows Manim Community's concepts,
names, defaults and visual style, but the engine underneath is new. This page lists every
difference that matters when you use it.

## 1. Language and scene model

| | Python Manim | manim-rust |
|---|---|---|
| Scene | Subclass `Scene`, override `construct(self)` | A closure: `manim::render("Name", \|s: &mut Scene\| { ... })` |
| Rendering a file | `manim -qh scene.py MyScene` (interpreted) | `manim-rs scene.rs -qh`: compiled in a hidden cache, run, then the executable is deleted. Only the script and video stay in your folder. ~1 s overhead once the engine is cached |
| Several scenes per file | `manim file.py SceneA SceneB` | Call `manim::render` several times in `main` |
| Mobject identity | Python object references, freely shared and mutated | The scene owns all mobjects; you hold a `MobjectId` (`Copy`) |
| Adding | `self.add(m)` | `let id = s.add(m);` (shown) or `s.insert(m)` (stored, hidden) |
| Mutating outside animations | `m.shift(UP)` | `s.modify(id, \|m\| m.shift(UP))` or `s[id].stroke_width = 2.0` |
| Building mobjects | Methods mutate in place and return `self` | Builder methods take and return the value: `Circle::new(1.0).set_fill(RED, 0.5).shift(UP)` |
| Optional arguments | Keyword arguments | Separate constructors (`Text::sized`, `Arrow::with_buff`) or builder methods (`.run_time(2.0)`) |
| `.animate` | `m.animate.shift(RIGHT).set_color(RED)` | `id.animate(\|m\| m.shift(RIGHT).set_color(RED))` |
| `self.play(a, b, run_time=2)` | Keyword applies to all | Per animation: `s.play((a.run_time(2.0), b.run_time(2.0)))`, or wrap them in `AnimationGroup::new(...).run_time(2.0)` |
| `ValueTracker` | Mobject with `get_value` / `set_value` | `let t = s.tracker(0.0)`, `w.value(t)`, animate it with `ChangeValue::new(t, 5.0)` |
| Updaters | `m.add_updater(lambda m, dt: ...)` | `s.add_updater(move \|w, dt\| ...)`: one closure with access to the whole world |
| `always_redraw` | `always_redraw(lambda: ...)` | `s.always_redraw(move \|w\| ...)` returns the new mobject's id |
| Errors | Exceptions at runtime | Type errors at compile time; `render` returns `anyhow::Result` |

## 2. Rendering

| | Python Manim | manim-rust |
|---|---|---|
| CPU backend | Cairo, sequential | tiny-skia, batches of frames rasterized in parallel (rayon) |
| GPU backend | OpenGL renderer, a separate code path with its own feature gaps | wgpu (Vulkan / DX12 / Metal): lyon tessellation, 4× MSAA, pipelined readback. Same display list as the CPU path, so identical features |
| Choosing a backend | `--renderer cairo\|opengl` | `--renderer auto\|cpu\|gpu\|skia\|vello`. `auto` at ≥1080p times the CPU on the scene's first frames and opens the GPU (hardware adapters only) only if the CPU is slower than the GPU has been on this machine; then it times both and keeps the faster. The CPU backend itself times tiny-skia against vello_cpu per path-complexity bucket |
| Fill rule | Cairo winding | Even-odd for shapes; non-zero for glyphs and SVG paths (variable-font contours overlap) |
| Anti-aliasing | Cairo analytic AA | CPU: analytic AA. GPU: 4× MSAA. Mean difference between the two is under 2/255 per channel (tested) |
| Translucent strokes | Single pass | Single pass on CPU. On GPU, overlapping stroke joins can double-blend |
| Frame dedup | No | Identical consecutive frames are rasterized once |
| `-s` (last frame only) | Skips animations | Runs scene logic but never rasterizes intermediate frames |

## 3. Text

| | Python Manim | manim-rust |
|---|---|---|
| `Text` | Pango layout, Cairo outlines | fontdb finds the font (system, or files/folders you register), rustybuzz shapes it, ttf-parser gives the outlines |
| Default font | Pango's default (often a serif) | The theme's body font, else the system sans-serif (Arial on Windows) |
| Weights | Named weights | 100–900; variable fonts get their `wght` axis set |
| Per-glyph submobjects | Yes | Yes: `Write` and `LaggedStart` stagger per letter |
| Indexing | `text[6:11]` counts non-space glyphs | `part("word")` / `chars(a, b)` count characters of the string (spaces included) |
| Complex scripts (Arabic, Devanagari, ligatures) | Yes (via Pango/HarfBuzz) | Yes (rustybuzz, a HarfBuzz port), with per-character font fallback |
| `MarkupText` | Yes | Yes: `<b>`, `<i>`, `<span color= weight= font= size=>` |
| `MathTex` / `Tex` | LaTeX (needs a TeX distribution) | Embedded Typst compiler: same idea, Typst math syntax (`x^2`, `integral_0^1`, `sum_(k=1)^n`), no install |

### Tables, matrices and code

| | Python Manim | manim-rust |
|---|---|---|
| `Table` entries | `Paragraph` (Pango, often a serif) | `Text` in the theme's body font |
| `Matrix` entries | `MathTex` (LaTeX: `"\pi"`) | Typst math (`"pi"`), set at Manim's size: digits 0.333 units tall at font size 48 |
| Matrix brackets | TeX delimiters (`\left[`) stretched to the entries | Drawn shapes with the same proportions: `[`, `(`, `{`, `\|`, `‖`, `⟨`, `.` |
| `IntegerMatrix` digits | TeX | `Text` digits, sized like Manim's |
| Structure | `matrix[0]` = entries, `matrix[1]`/`[2]` = brackets; table lines are direct members | Built mobject: a backgrounds group (highlights), the entries group (row by row), then lines (tables) or the brackets group (matrices). Use `get_entries`, `get_brackets`, `get_horizontal_lines`… rather than indices |
| Rows / columns | Live `VGroup`s | Rust: copies. Scripts: copies whose style changes also reach the entries; `set_row_colors` / `set_column_colors` edit in place |
| Positions | 1-based `(row, col)`, labels included | Same |
| `Code` highlighting | Pygments (hundreds of languages) | Built-in lexers for Python, Rust, JavaScript, TypeScript, C, C++, C#, Java, Go, Kotlin, Swift, JSON, Bash, SQL; unknown languages are an error, `"text"` disables highlighting |
| `Code` styles | All Pygments styles | 20 Pygments styles with Pygments' exact colors (`vim` default, `monokai`, `dracula`, `github-dark`, `one-dark`, `nord`, `gruvbox-*`, `solarized-*`, …) |
| `Code` font | `"Monospace"` (Pango picks) | The theme's code font, else Consolas / Menlo / DejaVu Sans Mono |
| `Code` parts | `code.code_lines`, `code.line_numbers`, `code.background` | Same names in scripts; in Rust, children of kind `CodeLines`, `CodeLineNumbers`, `CodeBackground` (`child_of_kind`) |

## 4. Video output

| | Python Manim | manim-rust |
|---|---|---|
| Encoder | PyAV + libx264, CRF 23 | ffmpeg subprocess. `auto` uses NVENC / QSV / AMF at ≥1080p30 (≥720p30 with NVIDIA's encoder library), else libx264 CRF 18 |
| Color conversion | swscale in-process, single-threaded, untagged | RGBA→YUV 4:2:0 in Rust across all cores. BT.601 for SD and BT.709 for HD, tagged in the file |
| Partial movie files | One file per `play`, concatenated at the end | Single pass, streamed straight to the encoder |
| Caching | Hash-based partial-movie cache | None. Rendering is fast enough that it hasn't been needed |
| Formats | MP4, MOV, WebM, GIF, PNG | MP4, GIF (pure Rust, no ffmpeg needed), PNG sequence |
| Sound | `add_sound` | `add_sound` / `add_sound_at` (files) and `add_samples` (raw audio), mixed and muxed with ffmpeg |
| Frame counts | `play`: ⌈t·fps⌉, `wait`: ⌊t·fps⌋ | Same rule; identical counts verified on all benchmark scenes |
| Odd resolutions | Handled by the encoder | Padded to even dimensions for H.264 |

## 5. Behaviour differences inside animations

- **During** an animation, a mobject is temporarily flattened into its leaf paths. When
  the animation finishes, the original hierarchy (or the target's, for transforms) comes
  back. Code that reads `s[id].children` from an updater *during* a `play` sees the
  flattened version.
- `FadeOut`, `Uncreate`, `Unwrite`, `RemoveTextLetterByLetter`, `ShrinkToCenter` and
  `ShowPassingFlash` hide the mobject and restore its original geometry, so `s.show(id)`
  brings it back intact.
- **Morph correspondence** goes beyond Manim's pairing by index. When two mobjects have
  different glyph counts, glyphs pair up in reading order by position and shape, so
  `A = π r · r` → `A = π r²` keeps `A`, `=`, `π` and `r` in place. Subpaths pair by size
  and position, and an extra contour (the hole of an `o`) shrinks into its own center.
  Closed paths are given the same winding direction and the start point that travels
  least, so shapes don't twist. A fill or stroke that is invisible on one side takes the
  other side's color. Colors still blend in RGB, as in Manim.
- `TransformMatchingTex` matches glyphs by shape, because an equation here is one
  typeset piece with no TeX substrings. It behaves like `TransformMatchingShapes`, and
  also pairs symbols that moved within a substring.
- Staggered animations (`Create` on a group or text, `Write`) ease each part separately,
  as Manim does. The stagger stays inside the run time, so a play always lasts exactly
  its `run_time`.
- Updaters always receive `dt`. Python distinguishes `lambda m:` from `lambda m, dt:`.
- `to_edge` and `to_corner` assume a 16:9 frame, like Manim's defaults.

## 6. What's missing

3D (`ThreeDScene`, surfaces, camera orientation), `MovingCameraScene`, LaTeX syntax
(equations use Typst syntax), `--preview`, configuration files
(`manim.cfg`), and Python bindings. Scenes can be written in TypeScript/JavaScript (see
[SCRIPTING.md](SCRIPTING.md)) as well as Rust.
