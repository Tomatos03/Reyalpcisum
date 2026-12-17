---
paths:
  - "crates/app/src/**/*.rs"
---

# UI Design Constraints

Apple Style: generated code must follow these constraints.

## Strictly Forbidden

- Gradient backgrounds
- Too many colors (more than 3)
- Heavy shadows `shadow-xl`, `shadow-2xl`
- Overcrowded elements
- Flashy decoration and animation

## Sizing and Layout

- No magic numbers for style sizes: prefer `m::radius_xs()` / `radius_sm()` / `radius_md()` / `radius_lg()` / `radius_xl()` / `radius_2xl()` for corner radii (use `.rounded_full()` for pills); when a new tier is needed, first add a named token in `crates/app/src/metrics.rs` — never write fixed values such as `.rounded(px(10.0))` directly in views.
- Spacing, padding, font sizes, line heights, and container sizes must use fixed logical pixels (directly `px()` or `m::text_px()` / `m::line_px()`); **never** scale font sizes, spacing, radii, or icons with window width/height. Responsive changes use breakpoints, dynamic column counts, and max width.
- The immersive page / MV overlay uses the same fixed tokens; window size may only branch between "fit / stack" layouts, never multiply font sizes or spacing.
- Generous whitespace (`py-20`, `py-24`).
- Max width: `max-w-5xl` or `max-w-[980px]`.
- Centering: `text-center`, `mx-auto`.

## Palette

Primary colors:

- Black: `text-black`, `bg-black`
- White: `text-white`, `bg-white`
- Apple gray background: `bg-[#f5f5f7]`

Accent colors:

- Apple blue: `#0071e3` (`text-[#0071e3]`, `bg-[#0071e3]`)
- Apple green: `#34c759`
- Apple red: `#ff3b30`

## Typography

- SF Pro–style font.
- Headings: `font-semibold tracking-tight`.
- Body: `font-normal`.
- Links: `text-[#0071e3] hover:underline`.

## Corners and Shadows

- Refined corners: `rounded-xl`, `rounded-2xl`, `rounded-full`; in code, prefer named tokens from `metrics.rs`.
- Subtle shadow: `shadow-[0_4px_12px_rgba(0,0,0,0.08)]`; `shadow-xl` and `shadow-2xl` are forbidden.

## Motion and Interaction

- Spring Physics: never use linear or basic ease. Use a smooth deceleration curve such as `transition-all duration-500 ease-[cubic-bezier(0.25,0.1,0.25,1)]`.
- Haptic Touch: every interactive element (buttons, cards) must have physical press damping — always add `active:scale-[0.98]` or `active:scale-[0.96]`.
- Contextual Depth: on card hover, use `group-hover` to subtly scale internal images or icons (`scale-105`) for parallax depth.
- Subtle Blurs: interactions may include smooth transitions of background blur or opacity.

## Self-Check

After generating code, verify:

1. Whitespace is generous.
2. Palette is restrained (black, white, gray + blue accent).
3. No gradients.
4. Overall feel is premium and minimal.
5. Corners/sizes are not hardcoded: use either named tokens from `metrics.rs` or fixed logical pixels; no window-size scaling is allowed.
