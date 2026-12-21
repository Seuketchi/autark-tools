// Autark's look as the title bar needs it: theme.toml read the way autark-common's theme.rs reads it (light, dark or
// auto, Linen or Frost, the dots or the quiet buttons, the font and the text size), the colours from its palette, and
// the bar drawn with cairo. Kept in step with crates/autark-common/src/theme.rs and chrome.rs by hand: the colours below
// are that file's tokens.
#pragma once

#include <cairo.h>
#include <cstdint>
#include <string>
#include <vector>

namespace autark_decor
{
struct rgba_t
{
    double r = 0, g = 0, b = 0, a = 1;
};

/** The look of the moment: what theme.toml and the night flag say, with the palette worked out. */
struct look_t
{
    bool dark  = false;
    bool frost = false;
    /** Frost with controls = "dots": three coloured dots at the left. Otherwise Linen's quiet buttons at the right. */
    bool dots = false;
    std::string font = "Geist";
    double text_scale = 1.0;

    rgba_t bar;         // the bar: the app header's fill (Frost's ground, Linen's sidebar)
    rgba_t text;        // the title
    rgba_t text2;       // the quiet buttons' symbols
    rgba_t text3;       // the title and symbols while the window isn't focused
    rgba_t border;      // the window's edge
    rgba_t danger;      // close under the pointer
    rgba_t dot_close, dot_minimize, dot_zoom;

    /** Reads theme.toml ($XDG_CONFIG_HOME/autark, or ~/.config/autark) and, for theme = "auto", the night flag
     *  ($XDG_RUNTIME_DIR/autark/night). A missing or unreadable file is the default: Linen, light. */
    static look_t load();
    /** A fingerprint of the files load() reads, cheap to take: when it changes, load again. */
    static std::string stamp();
    bool operator ==(const look_t& other) const;
};

enum button_kind_t
{
    BUTTON_MINIMIZE,
    BUTTON_MAXIMIZE,
    BUTTON_CLOSE,
};

/** The 1 px line round the window, as GTK draws round its own windows. */
rgba_t outline();

/** One window button in the bar, in logical pixels from the bar's top left. */
struct button_t
{
    button_kind_t kind;
    double x, y, w, h;
    bool contains(double px, double py) const
    {
        return px >= x && px < x + w && py >= y && py < y + h;
    }
};

/** Sizes, in logical pixels. The bar is a compact Autark header (app.css .app-header.compact): 38 px. */
struct metrics_t
{
    int title_height = 38;
    double radius    = 12; // --radius-window
};

/** Where the buttons go for this look and width, and the area the dots react to as a group (empty for the quiet
 *  buttons). A dialog (a window with a parent) has no minimise. */
struct bar_layout_t
{
    std::vector<button_t> buttons;
    double group_x0 = 0, group_x1 = 0;
    double title_x0 = 0, title_x1 = 0;
};

bar_layout_t layout_bar(const look_t& look, const metrics_t& m, double width, bool dialog);

/** What the bar shows: everything that changes its pixels. */
struct bar_state_t
{
    std::string title;
    bool active    = true;
    bool maximized = false;
    int hovered    = -1; // index into the layout's buttons
    int pressed    = -1;
    bool group_hovered = false;
};

/** The window's shadow as eight tiles (corners and one-pixel slices of the edges between them), the same for every
 *  size: GTK's own window shadow (0 3px 9px 1px black at 50 %) round a window with rounded top corners, cut away where
 *  the window is. Each tile is in logical pixels from the window's top left; an edge slice is stretched along its
 *  edge. Only for windows at least min_size wide and tall. */
struct shadow_t
{
    static constexpr int extent = 18;
    double min_size = 0;
    struct tile_t
    {
        cairo_surface_t *surface; // the caller frees
        double x, y, w, h;        // where it goes: x and y measured from the near corner; see stretch
        int anchor_x, anchor_y;   // 0: from the left/top, 1: from the right/bottom
        bool stretch_x, stretch_y;
    };
    std::vector<tile_t> tiles;
};

shadow_t make_shadow(const metrics_t& m, double scale);

/** The bar, width x title_height logical pixels, drawn at `scale`. The caller owns the surface. */
cairo_surface_t *draw_bar(const look_t& look, const metrics_t& m, const bar_layout_t& layout,
    const bar_state_t& state, int width, double scale);
}
