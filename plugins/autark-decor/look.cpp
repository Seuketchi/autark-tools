#include "look.hpp"

#include <cmath>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>
#include <sys/stat.h>

#include <pango/pangocairo.h>

namespace autark_decor
{
namespace
{
rgba_t hex(const char *h, double alpha = 1.0)
{
    unsigned v = std::strtoul(h + 1, nullptr, 16);
    return {((v >> 16) & 0xff) / 255.0, ((v >> 8) & 0xff) / 255.0, (v & 0xff) / 255.0, alpha};
}

rgba_t with_alpha(rgba_t c, double alpha)
{
    c.a = alpha;
    return c;
}

std::string env_or(const char *name, const std::string& fallback)
{
    const char *value = std::getenv(name);
    return (value && *value) ? std::string{value} : fallback;
}

std::string config_dir()
{
    return env_or("XDG_CONFIG_HOME", env_or("HOME", "") + "/.config");
}

std::string theme_path()
{
    return config_dir() + "/autark/theme.toml";
}

std::string night_path()
{
    return env_or("XDG_RUNTIME_DIR", "/tmp") + "/autark/night";
}

std::string read_file(const std::string& path)
{
    std::ifstream in(path);
    std::stringstream ss;
    ss << in.rdbuf();
    return ss.str();
}

std::string trim(const std::string& s)
{
    auto a = s.find_first_not_of(" \t\r\n");
    if (a == std::string::npos)
    {
        return "";
    }

    auto b = s.find_last_not_of(" \t\r\n");
    return s.substr(a, b - a + 1);
}

/** \`key = value\` lines of a flat TOML file, with quotes taken off and comments dropped. Enough for theme.toml. */
std::string toml_value(const std::string& text, const std::string& key)
{
    std::istringstream lines(text);
    std::string line;
    while (std::getline(lines, line))
    {
        auto eq = line.find('=');
        if ((eq == std::string::npos) || (trim(line.substr(0, eq)) != key))
        {
            continue;
        }

        std::string value = trim(line.substr(eq + 1));
        if (!value.empty() && (value[0] == '"'))
        {
            auto end = value.find('"', 1);
            return value.substr(1, end == std::string::npos ? std::string::npos : end - 1);
        }

        auto hash = value.find('#');
        return trim(value.substr(0, hash));
    }

    return "";
}

void path_svg(cairo_t *cr, const char *d)
{
    // m/M, h, v, l, c and z of an icon's path: enough for Adwaita's window-*-symbolic shapes.
    char cmd = 0;
    const char *p = d;
    bool first = true;
    auto number = [&] ()
    {
        char *end;
        double v = std::strtod(p, &end);
        p = end;
        return v;
    };
    while (*p)
    {
        while (*p == ' ' || *p == ',')
        {
            p++;
        }

        if (!*p)
        {
            break;
        }

        if (std::strchr("mMhHvVlLcCzZ", *p))
        {
            cmd = *p++;
            if ((cmd == 'z') || (cmd == 'Z'))
            {
                cairo_close_path(cr);
            }

            continue;
        }

        switch (cmd)
        {
          case 'm':
          {
            double x = number(), y = number();
            if (first)
            {
                cairo_move_to(cr, x, y);
            } else
            {
                cairo_rel_move_to(cr, x, y);
            }

            first = false;
            cmd   = 'l';
            break;
          }

          case 'h':
            cairo_rel_line_to(cr, number(), 0);
            break;

          case 'v':
            cairo_rel_line_to(cr, 0, number());
            break;

          case 'l':
          {
            double x = number(), y = number();
            cairo_rel_line_to(cr, x, y);
            break;
          }

          case 'c':
          {
            double a = number(), b = number(), c = number(), e = number(), f = number(), g = number();
            cairo_rel_curve_to(cr, a, b, c, e, f, g);
            break;
          }

          default:
            p++;
            break;
        }
    }
}

// Adwaita's symbolic window icons (/usr/share/icons/Adwaita/symbolic/ui/window-*-symbolic.svg), the ones GTK puts in
// every Autark app's window buttons. 16 x 16 units.
const char *ICON_CLOSE =
    "m 4 4 h 1 h 0.03125 c 0.253906 0.011719 0.511719 0.128906 0.6875 0.3125 l 2.28125 2.28125 l 2.3125 -2.28125 "
    "c 0.265625 -0.230469 0.445312 -0.304688 0.6875 -0.3125 h 1 v 1 c 0 0.285156 -0.035156 0.550781 -0.25 0.75 "
    "l -2.28125 2.28125 l 2.25 2.25 c 0.1875 0.1875 0.28125 0.453125 0.28125 0.71875 v 1 h -1 "
    "c -0.265625 0 -0.53125 -0.09375 -0.71875 -0.28125 l -2.28125 -2.28125 l -2.28125 2.28125 "
    "c -0.1875 0.1875 -0.453125 0.28125 -0.71875 0.28125 h -1 v -1 c 0 -0.265625 0.09375 -0.53125 0.28125 -0.71875 "
    "l 2.28125 -2.25 l -2.28125 -2.28125 c -0.210938 -0.195312 -0.304688 -0.46875 -0.28125 -0.75 z";
const char *ICON_MAXIMIZE =
    "m 3.988281 3.992188 v 8.011718 h 8.011719 v -8.011718 z m 2 2 h 4.011719 v 4.011718 h -4.011719 z";
const char *ICON_RESTORE =
    "m 4.988281 4.992188 v 6.011718 h 6.011719 v -6.011718 z m 2 2 h 2.011719 v 2.011718 h -2.011719 z";
const char *ICON_MINIMIZE = "m 4 10.007812 h 8 v 1.988282 h -8 z";

void set(cairo_t *cr, rgba_t c)
{
    cairo_set_source_rgba(cr, c.r, c.g, c.b, c.a);
}

void icon(cairo_t *cr, button_kind_t kind, bool maximized, double cx, double cy, double size, rgba_t colour)
{
    const char *d = kind == BUTTON_CLOSE ? ICON_CLOSE :
        kind == BUTTON_MINIMIZE ? ICON_MINIMIZE : (maximized ? ICON_RESTORE : ICON_MAXIMIZE);
    cairo_save(cr);
    cairo_translate(cr, cx - size / 2, cy - size / 2);
    cairo_scale(cr, size / 16.0, size / 16.0);
    cairo_new_path(cr);
    path_svg(cr, d);
    cairo_set_fill_rule(cr, CAIRO_FILL_RULE_EVEN_ODD);
    set(cr, colour);
    cairo_fill(cr);
    cairo_restore(cr);
}

void rounded_rect(cairo_t *cr, double x, double y, double w, double h, double r)
{
    cairo_new_sub_path(cr);
    cairo_arc(cr, x + w - r, y + r, r, -M_PI / 2, 0);
    cairo_arc(cr, x + w - r, y + h - r, r, 0, M_PI / 2);
    cairo_arc(cr, x + r, y + h - r, r, M_PI / 2, M_PI);
    cairo_arc(cr, x + r, y + r, r, M_PI, 3 * M_PI / 2);
    cairo_close_path(cr);
}
} // namespace

rgba_t outline()
{
    // GTK's window outline: 0 0 0 1px black at 23 %.
    return {0, 0, 0, 0.23};
}

std::string look_t::stamp()
{
    std::string out;
    for (const auto& path : {theme_path(), night_path()})
    {
        struct stat st;
        if (stat(path.c_str(), &st) == 0)
        {
            out += std::to_string(st.st_mtim.tv_sec) + "." + std::to_string(st.st_mtim.tv_nsec) + ":" +
                std::to_string(st.st_size) + ":" + std::to_string(st.st_ino) + ";";
        } else
        {
            out += "-;";
        }
    }

    return out;
}

look_t look_t::load()
{
    const std::string text = read_file(theme_path());
    look_t look;
    const std::string mode = toml_value(text, "theme");
    if (mode == "dark")
    {
        look.dark = true;
    } else if (mode == "auto")
    {
        look.dark = trim(read_file(night_path())) == "1";
    }

    look.frost = toml_value(text, "look") == "frost";
    const std::string controls = toml_value(text, "controls");
    look.dots = look.frost && (controls.empty() || (controls == "dots"));
    const std::string font = toml_value(text, "font");
    look.font = font.empty() ? (look.frost ? "Inter" : "Geist") : font;
    const std::string size = toml_value(text, "text_size");
    if (!size.empty())
    {
        double percent = std::strtod(size.c_str(), nullptr);
        look.text_scale = std::fmin(std::fmax(percent, 80.0), 200.0) / 100.0;
    }

    const bool contrast = toml_value(text, "contrast") == "true";

    // theme.rs: Palette::frost and Palette::linen (ground or sidebar, text, text2, text3, border, danger), and the
    // contrast overrides of text2, text3 and border.
    if (look.frost && look.dark)
    {
        look.bar   = hex("#1B2330");
        look.text  = hex("#F1F4F5");
        look.text2 = hex(contrast ? "#D1D1D6" : "#B9C4CF");
        look.text3 = hex(contrast ? "#AEAEB2" : "#A5A5AA");
        look.border = hex(contrast ? "#636366" : "#2C3645");
        look.danger = hex("#FF9597");
    } else if (look.frost)
    {
        look.bar   = hex("#F2F4F3");
        look.text  = hex("#17201D");
        look.text2 = hex(contrast ? "#3A3A3C" : "#48554F");
        look.text3 = hex(contrast ? "#55555A" : "#5F5F63");
        look.border = hex(contrast ? "#B5B5BA" : "#DDE2E0");
        look.danger = hex("#AB2528");
    } else if (look.dark)
    {
        look.bar   = hex("#201E1A");
        look.text  = hex("#ECE8E1");
        look.text2 = hex(contrast ? "#CFC8BD" : "#B6B0A7");
        look.text3 = hex(contrast ? "#B3AC9F" : "#A5A097");
        look.border = hex(contrast ? "#5A554D" : "#3A3731");
        look.danger = hex("#EB9C8C");
    } else
    {
        look.bar   = hex("#EFECE5");
        look.text  = hex("#24221E");
        look.text2 = hex(contrast ? "#4A453F" : "#5A544D");
        look.text3 = hex(contrast ? "#57524B" : "#666158");
        look.border = hex(contrast ? "#C2BAAC" : "#E2DDD3");
        look.danger = hex("#973E2F");
    }

    look.dot_close    = hex("#EC6765");
    look.dot_minimize = hex("#F7CE46");
    look.dot_zoom     = hex("#65C466");
    return look;
}

bool look_t::operator ==(const look_t& o) const
{
    auto same = [] (rgba_t a, rgba_t b)
    {
        return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
    };
    return dark == o.dark && frost == o.frost && dots == o.dots && font == o.font && text_scale == o.text_scale &&
           same(bar, o.bar) && same(text, o.text) && same(text2, o.text2) && same(text3, o.text3) &&
           same(border, o.border) && same(danger, o.danger);
}

shadow_t make_shadow(const metrics_t& m, double scale)
{
    // A window big enough that its corners don't meet, drawn on a canvas with room for the shadow, blurred once.
    const double E = shadow_t::extent, R = m.radius, K = R + E;
    const double sigma = 4.5, spread = 1, dy = 3, alpha = 0.5;
    const double V = 2 * K + 2;
    const int n = (int)std::ceil((V + 2 * E) * scale);
    auto mask   = cairo_image_surface_create(CAIRO_FORMAT_A8, n, n);
    auto window = cairo_image_surface_create(CAIRO_FORMAT_A8, n, n);
    auto top_rounded = [&] (cairo_surface_t *s, double x, double y, double w, double h, double r)
    {
        auto cr = cairo_create(s);
        cairo_scale(cr, scale, scale);
        cairo_new_path(cr);
        cairo_move_to(cr, x, y + h);
        cairo_arc(cr, x + r, y + r, r, M_PI, 3 * M_PI / 2);
        cairo_arc(cr, x + w - r, y + r, r, 3 * M_PI / 2, 2 * M_PI);
        cairo_line_to(cr, x + w, y + h);
        cairo_close_path(cr);
        cairo_set_source_rgba(cr, 0, 0, 0, 1);
        cairo_fill(cr);
        cairo_destroy(cr);
        cairo_surface_flush(s);
    };
    top_rounded(mask, E - spread, E - spread + dy, V + 2 * spread, V + 2 * spread, R + spread);
    top_rounded(window, E, E, V, V, R);

    // Gaussian blur, one direction then the other.
    const int stride = cairo_image_surface_get_stride(mask);
    const unsigned char *src = cairo_image_surface_get_data(mask);
    const unsigned char *win = cairo_image_surface_get_data(window);
    const double sd = sigma * scale;
    const int radius = (int)std::ceil(3 * sd);
    std::vector<double> kernel(2 * radius + 1);
    double sum = 0;
    for (int i = -radius; i <= radius; i++)
    {
        sum += kernel[i + radius] = std::exp(-(i * i) / (2 * sd * sd));
    }

    for (auto& k : kernel)
    {
        k /= sum;
    }

    std::vector<double> a(n * n), b(n * n);
    for (int y = 0; y < n; y++)
    {
        for (int x = 0; x < n; x++)
        {
            a[y * n + x] = src[y * stride + x] / 255.0;
        }
    }

    for (int y = 0; y < n; y++)
    {
        for (int x = 0; x < n; x++)
        {
            double v = 0;
            for (int i = -radius; i <= radius; i++)
            {
                int xx = x + i;
                if (xx >= 0 && xx < n)
                {
                    v += a[y * n + xx] * kernel[i + radius];
                }
            }

            b[y * n + x] = v;
        }
    }

    auto out = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, n, n);
    cairo_surface_flush(out);
    unsigned char *dst = cairo_image_surface_get_data(out);
    const int ostride  = cairo_image_surface_get_stride(out);
    for (int y = 0; y < n; y++)
    {
        for (int x = 0; x < n; x++)
        {
            double v = 0;
            for (int i = -radius; i <= radius; i++)
            {
                int yy = y + i;
                if (yy >= 0 && yy < n)
                {
                    v += b[yy * n + x] * kernel[i + radius];
                }
            }

            // Nothing under the window itself: only round it, and in its cut-off top corners.
            v *= alpha * (1.0 - win[y * stride + x] / 255.0);
            uint32_t px = (uint32_t)std::lround(std::fmin(1.0, v) * 255.0) << 24;
            std::memcpy(dst + y * ostride + x * 4, &px, 4);
        }
    }

    cairo_surface_mark_dirty(out);
    cairo_surface_destroy(mask);
    cairo_surface_destroy(window);

    // Cut the tiles out. Canvas pixels: the window starts at c and is v wide; corners reach k into it.
    shadow_t shadow;
    shadow.min_size = 2 * K + 1;
    const int c = (int)std::lround(E * scale), k = (int)std::lround(K * scale), v = (int)std::lround(V * scale);
    auto cut = [&] (int x, int y, int w, int h)
    {
        auto s  = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, w, h);
        auto cr = cairo_create(s);
        cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
        cairo_set_source_surface(cr, out, -x, -y);
        cairo_paint(cr);
        cairo_destroy(cr);
        cairo_surface_flush(s);
        return s;
    };
    const int far = c + v; // where the window ends on the canvas
    // Corners: E outside, K inside.
    shadow.tiles.push_back({cut(0, 0, c + k, c + k), -E, -E, E + K, E + K, 0, 0, false, false});
    shadow.tiles.push_back({cut(far - k, 0, c + k, c + k), -K, -E, E + K, E + K, 1, 0, false, false});
    shadow.tiles.push_back({cut(0, far - k, c + k, n - (far - k)), -E, -K, E + K, E + K, 0, 1, false, false});
    shadow.tiles.push_back({cut(far - k, far - k, n - (far - k), n - (far - k)), -K, -K, E + K, E + K, 1, 1,
        false, false});
    // Edges: a one-pixel slice from the middle, stretched between the corners.
    shadow.tiles.push_back({cut(c + k, 0, 1, c), K, -E, 0, E, 0, 0, true, false});
    shadow.tiles.push_back({cut(c + k, far, 1, n - far), K, 0, 0, E, 0, 1, true, false});
    shadow.tiles.push_back({cut(0, c + k, c, 1), -E, K, E, 0, 0, 0, false, true});
    shadow.tiles.push_back({cut(far, c + k, n - far, 1), 0, K, E, 0, 1, 0, false, true});
    cairo_surface_destroy(out);
    return shadow;
}

bar_layout_t layout_bar(const look_t& look, const metrics_t& m, double width, bool dialog)
{
    bar_layout_t out;
    std::vector<button_kind_t> kinds;
    const double h = m.title_height;
    if (look.dots)
    {
        // As an Autark app draws them (measured on autark-calc under Frost): 12 px dots, the first centred 24 px
        // from the window's edge, 26 px apart; close, minimise, zoom.
        kinds = {BUTTON_CLOSE};
        if (!dialog)
        {
            kinds.push_back(BUTTON_MINIMIZE);
        }

        kinds.push_back(BUTTON_MAXIMIZE);
        double x = 18;
        for (auto kind : kinds)
        {
            out.buttons.push_back({kind, x, (h - 12) / 2, 12, 12});
            x += 26;
        }

        out.group_x0 = 8;
        out.group_x1 = x - 26 + 12 + 10;
        out.title_x0 = out.group_x1 + 8;
        out.title_x1 = width - out.title_x0;
    } else
    {
        // chrome.rs CSS: 28 px buttons; as an Autark app places them (measured on autark-calc under Linen): 8 px
        // apart, close centred 30 px from the window's right edge. Minimise, maximise, close.
        if (!dialog)
        {
            kinds.push_back(BUTTON_MINIMIZE);
        }

        kinds.push_back(BUTTON_MAXIMIZE);
        kinds.push_back(BUTTON_CLOSE);
        double x = width - 16 - kinds.size() * 28.0 - (kinds.size() - 1) * 8.0;
        const double start = x;
        for (auto kind : kinds)
        {
            out.buttons.push_back({kind, x, (h - 28) / 2, 28, 28});
            x += 28 + 8;
        }

        out.title_x1 = start - 12;
        out.title_x0 = width - start + 12;
    }

    // The title is centred on the whole bar, so it keeps the same room on both sides.
    if (out.title_x1 < out.title_x0)
    {
        out.title_x1 = out.title_x0;
    }

    return out;
}

cairo_surface_t *draw_bar(const look_t& look, const metrics_t& m, const bar_layout_t& layout,
    const bar_state_t& state, int width, double scale)
{
    const int h = m.title_height;
    auto surface = cairo_image_surface_create(CAIRO_FORMAT_ARGB32,
        std::max(1, (int)std::ceil(width * scale)), std::max(1, (int)std::ceil(h * scale)));
    auto cr = cairo_create(surface);
    cairo_scale(cr, scale, scale);
    cairo_set_antialias(cr, CAIRO_ANTIALIAS_BEST);

    // The fill, with the window's rounded top corners (square while maximised), inside a 1 px outline that lines up
    // with the one round the rest of the window.
    const double r = state.maximized ? 0 : m.radius;
    cairo_new_path(cr);
    cairo_move_to(cr, 1, h);
    cairo_line_to(cr, 1, r > 0 ? r : 1);
    if (r > 0)
    {
        cairo_arc(cr, r, r, r - 1, M_PI, 3 * M_PI / 2);
    }

    cairo_line_to(cr, width - (r > 0 ? r : 1), 1);
    if (r > 0)
    {
        cairo_arc(cr, width - r, r, r - 1, 3 * M_PI / 2, 2 * M_PI);
    }

    cairo_line_to(cr, width - 1, h);
    cairo_close_path(cr);
    set(cr, look.bar);
    cairo_fill(cr);
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_move_to(cr, 0.5, h);
    cairo_line_to(cr, 0.5, r > 0 ? r : 0.5);
    if (r > 0)
    {
        cairo_arc(cr, r, r, r - 0.5, M_PI, 3 * M_PI / 2);
    }

    cairo_line_to(cr, width - (r > 0 ? r : 0.5), 0.5);
    if (r > 0)
    {
        cairo_arc(cr, width - r, r, r - 0.5, 3 * M_PI / 2, 2 * M_PI);
    }

    cairo_line_to(cr, width - 0.5, h);
    cairo_set_line_width(cr, 1);
    set(cr, outline());
    cairo_stroke(cr);
    cairo_restore(cr);

    // The header's bottom line: inset 0 -1px alpha(@text, 0.08).
    set(cr, with_alpha(look.text, 0.08));
    cairo_rectangle(cr, 1, h - 1, width - 2, 1);
    cairo_fill(cr);

    // The title: bold 13 px (app.css .app-title), centred, cut short with an ellipsis.
    const double title_w = layout.title_x1 - layout.title_x0;
    if ((title_w > 8) && !state.title.empty())
    {
        auto pl = pango_cairo_create_layout(cr);
        auto font = pango_font_description_from_string((look.font + ", Geist, Inter, sans-serif").c_str());
        pango_font_description_set_weight(font, PANGO_WEIGHT_BOLD);
        pango_font_description_set_absolute_size(font, 13.0 * look.text_scale * PANGO_SCALE);
        pango_layout_set_font_description(pl, font);
        pango_font_description_free(font);
        pango_layout_set_text(pl, state.title.c_str(), -1);
        pango_layout_set_width(pl, (int)(title_w * PANGO_SCALE));
        pango_layout_set_ellipsize(pl, PANGO_ELLIPSIZE_END);
        pango_layout_set_single_paragraph_mode(pl, TRUE);
        pango_layout_set_alignment(pl, PANGO_ALIGN_CENTER);
        int tw, th;
        pango_layout_get_pixel_size(pl, &tw, &th);
        set(cr, state.active ? look.text : look.text3);
        cairo_move_to(cr, layout.title_x0, std::round((h - th) / 2.0));
        pango_cairo_show_layout(cr, pl);
        g_object_unref(pl);
    }

    // The buttons.
    for (size_t i = 0; i < layout.buttons.size(); i++)
    {
        const auto& b = layout.buttons[i];
        const bool hovered = (int)i == state.hovered;
        const bool pressed = (int)i == state.pressed && hovered;
        const double cx = b.x + b.w / 2, cy = b.y + b.h / 2;
        if (look.dots)
        {
            // dots_css: the colour, grey while the window isn't focused (until the pointer is over them), darker
            // while held, the symbol only while the pointer is over the group.
            rgba_t fill = b.kind == BUTTON_CLOSE ? look.dot_close :
                b.kind == BUTTON_MINIMIZE ? look.dot_minimize : look.dot_zoom;
            if (!state.active && !state.group_hovered)
            {
                fill = with_alpha(look.text, 0.18);
            }

            if (pressed)
            {
                fill.r *= 0.82, fill.g *= 0.82, fill.b *= 0.82;
            }

            set(cr, fill);
            cairo_arc(cr, cx, cy, 6, 0, 2 * M_PI);
            cairo_fill(cr);
            // dots_css's ring: 1 px in the text colour, inside the 12 px.
            set(cr, look.text);
            cairo_set_line_width(cr, 1);
            cairo_arc(cr, cx, cy, 5.5, 0, 2 * M_PI);
            cairo_stroke(cr);
            if (state.group_hovered)
            {
                icon(cr, b.kind, state.maximized, cx, cy, 8, rgba_t{0, 0, 0, 0.62});
            }
        } else
        {
            // chrome.rs CSS: no plate until hovered (text at 8 %, 14 % held), close turning red with
            // its symbol in on_danger: near-black in the dark looks, whose danger is a light red.
            rgba_t glyph = state.active ? look.text2 : look.text3;
            if (hovered)
            {
                if (b.kind == BUTTON_CLOSE)
                {
                    rgba_t plate = look.danger;
                    if (pressed)
                    {
                        plate.r *= 0.88, plate.g *= 0.88, plate.b *= 0.88;
                    }

                    set(cr, plate);
                    glyph = hex(look.dark ? "#1D1D1F" : "#FFFFFF");
                } else
                {
                    set(cr, with_alpha(look.text, pressed ? 0.14 : 0.08));
                    glyph = look.text;
                }

                rounded_rect(cr, b.x, b.y, b.w, b.h, 8);
                cairo_fill(cr);
            }

            icon(cr, b.kind, state.maximized, cx, cy, 14, glyph);
        }
    }

    cairo_destroy(cr);
    cairo_surface_flush(surface);
    return surface;
}
}
