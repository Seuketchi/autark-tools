// Autark's title bars for windows that ask the compositor to draw one (server-side decorations): FigCraft and other
// winit apps, foot, Qt apps. A replacement for Wayfire's own decoration plugin, built on its source (Wayfire 0.11,
// plugins/decor), drawn the way Autark's own apps draw their headers: the theme's colours and font, light or dark (and
// following theme.toml when it changes), the title centred and cut short, Linen's quiet buttons at the right or
// Frost's dots at the left, rounded top corners.
//
// Each decorated window gets one scene node behind its surface: the bar above the window and a 1 px edge round the
// rest, plus an invisible grip outside the edge for resizing. The bar is drawn with cairo into one texture, drawn again
// only when something in it changes (title, focus, size, a button's hover or press, the look).

#include <wayfire/per-output-plugin.hpp>
#include <wayfire/view.hpp>
#include <wayfire/workarea.hpp>
#include <wayfire/matcher.hpp>
#include <wayfire/workspace-set.hpp>
#include <wayfire/output.hpp>
#include <wayfire/signal-definitions.hpp>
#include <wayfire/txn/transaction-manager.hpp>
#include <wayfire/core.hpp>
#include <wayfire/plugin.hpp>
#include <wayfire/toplevel-view.hpp>
#include <wayfire/toplevel.hpp>
#include <wayfire/scene.hpp>
#include <wayfire/scene-input.hpp>
#include <wayfire/scene-operations.hpp>
#include <wayfire/scene-render.hpp>
#include <wayfire/window-manager.hpp>
#include <wayfire/nonstd/wlroots-full.hpp>
#include <wayfire/plugins/common/cairo-util.hpp>
#include <wayfire/util.hpp>
#include <linux/input-event-codes.h>

#include <set>

#include "look.hpp"

namespace autark_decor
{
/** The look every bar draws with, read again when theme.toml or the night flag changes. */
struct shared_look_t
{
    look_t look = look_t::load();
    std::string stamp = look_t::stamp();
    uint64_t generation = 0;
};

static shared_look_t& shared()
{
    static shared_look_t s;
    return s;
}

class decor_node_t;
static std::set<decor_node_t*> all_nodes;

class decor_node_t : public wf::scene::node_t, public wf::pointer_interaction_t, public wf::touch_interaction_t
{
    std::weak_ptr<wf::toplevel_view_interface_t> _view;
    wf::signal::connection_t<wf::view_title_changed_signal> on_title = [=, this] (auto)
    {
        damage_all();
    };

    wf::owned_texture_t bar_texture;
    std::string bar_key;

    struct shadow_tile_t
    {
        wf::owned_texture_t texture;
        shadow_t::tile_t where;
    };
    std::vector<std::unique_ptr<shadow_tile_t>> shadow_tiles;
    double shadow_scale = 0;
    double shadow_min   = 0;

    bar_layout_t layout;
    bar_state_t state;
    std::optional<wf::pointf_t> pointer;
    bool grabbed = false;
    wf::pointf_t grab_origin;
    bool double_click_at_release = false;
    wf::wl_timer<false> double_click;

  public:
    metrics_t metrics;
    int edge = 1;   // the visible edge round the window, in px
    int grip = 6;   // how far outside the edge the pointer can still take hold to resize
    wf::dimensions_t size{0, 0};
    bool fullscreen = false;

    decor_node_t(wayfire_toplevel_view view, int title_height) : node_t(false)
    {
        metrics.title_height = title_height;
        _view = view->weak_from_this();
        view->connect(&on_title);
        all_nodes.insert(this);
    }

    ~decor_node_t()
    {
        all_nodes.erase(this);
    }

    bool dialog()
    {
        auto view = _view.lock();
        return view && view->parent;
    }

    bool maximized()
    {
        auto view = _view.lock();
        return view && (view->pending_tiled_edges() == wf::TILED_EDGES_ALL);
    }

    bool tiled()
    {
        auto view = _view.lock();
        return view && view->pending_tiled_edges();
    }

    int top()
    {
        return fullscreen ? 0 : metrics.title_height;
    }

    int side()
    {
        return fullscreen ? 0 : edge;
    }

    wf::pointf_t get_offset()
    {
        return {(double)-side(), (double)-top()};
    }

    void damage_all()
    {
        wf::scene::damage_node(shared_from_this(), get_bounding_box());
    }

    void relayout()
    {
        layout = layout_bar(shared().look, metrics, size.width, dialog());
        state.hovered = state.pressed = -1;
    }

    // Drawing ---------------------------------------------------------------------------------------------------

    void update_texture(double scale)
    {
        auto view = _view.lock();
        if (!view)
        {
            return;
        }

        state.title     = view->get_title();
        state.active    = view->activated;
        state.maximized = tiled();
        const std::string key = std::to_string(shared().generation) + "|" + std::to_string(size.width) + "|" +
            std::to_string(scale) + "|" + state.title + "|" + std::to_string(state.active) +
            std::to_string(state.maximized) + "|" + std::to_string(state.hovered) + "," +
            std::to_string(state.pressed) + "," + std::to_string(state.group_hovered) + "|" +
            std::to_string(layout.buttons.size());
        if ((key == bar_key) && bar_texture.get_texture())
        {
            return;
        }

        auto surface = draw_bar(shared().look, metrics, layout, state, size.width, scale);
        bar_texture = wf::owned_texture_t{surface};
        cairo_surface_destroy(surface);
        bar_key = key;
    }

    /** Whether the window has a shadow: not while maximised or tiled, and not when too small for its corners. */
    bool shadowed()
    {
        return !fullscreen && !tiled() && (size.width >= shadow_min) && (size.height >= shadow_min);
    }

    void render_shadow(const wf::scene::render_instruction_t& data, wf::pointf_t o)
    {
        if (shadow_scale != data.target.scale)
        {
            auto shadow = make_shadow(metrics, data.target.scale);
            shadow_tiles.clear();
            for (auto& tile : shadow.tiles)
            {
                auto t = std::make_unique<shadow_tile_t>();
                t->texture = wf::owned_texture_t{tile.surface};
                cairo_surface_destroy(tile.surface);
                t->where = tile;
                shadow_tiles.push_back(std::move(t));
            }

            shadow_scale = data.target.scale;
            shadow_min   = shadow.min_size;
        }

        if (!shadowed())
        {
            return;
        }

        for (auto& t : shadow_tiles)
        {
            const auto& w = t->where;
            wf::geometry_t g;
            g.x = o.x + w.x + (w.anchor_x ? size.width : 0);
            g.y = o.y + w.y + (w.anchor_y ? size.height : 0);
            g.width  = w.stretch_x ? size.width - 2 * w.x : w.w;
            g.height = w.stretch_y ? size.height - 2 * w.y : w.h;
            data.pass->add_texture(t->texture.get_texture(), data.target, g, data.damage);
        }
    }

    void render(const wf::scene::render_instruction_t& data)
    {
        if (fullscreen || (size.width <= 0))
        {
            return;
        }

        auto o = get_offset();
        render_shadow(data, o);
        update_texture(data.target.scale);
        wf::geometry_t bar{o.x, o.y, (double)size.width, (double)metrics.title_height};
        data.pass->add_texture(bar_texture.get_texture(), data.target, bar, data.damage);

        // The outline round the rest of the window.
        const auto c = outline();
        const wf::color_t colour{c.r * c.a, c.g * c.a, c.b * c.a, c.a};
        const double below = o.y + metrics.title_height;
        const double rest  = size.height - metrics.title_height;
        if ((edge > 0) && (rest > 0))
        {
            data.pass->add_rect(colour, data.target, {o.x, below, (double)edge, rest}, data.damage);
            data.pass->add_rect(colour, data.target,
                {o.x + size.width - edge, below, (double)edge, rest}, data.damage);
            data.pass->add_rect(colour, data.target,
                {o.x, o.y + size.height - edge, (double)size.width, (double)edge}, data.damage);
        }
    }

    class render_instance_t : public wf::scene::render_instance_t
    {
        std::shared_ptr<decor_node_t> self;
        wf::scene::damage_callback push_damage;
        wf::signal::connection_t<wf::scene::node_damage_signal> on_damage = [=, this] (wf::scene::node_damage_signal *ev)
        {
            push_damage(ev->region);
        };

      public:
        render_instance_t(decor_node_t *self, wf::scene::damage_callback push_damage)
        {
            this->self = std::dynamic_pointer_cast<decor_node_t>(self->shared_from_this());
            this->push_damage = push_damage;
            self->connect(&on_damage);
        }

        void schedule_instructions(std::vector<wf::scene::render_instruction_t>& instructions,
            const wf::render_target_t& target, wf::regionf_t& damage) override
        {
            wf::regionf_t ours = damage & self->get_bounding_box();
            if (!ours.empty())
            {
                instructions.push_back(wf::scene::render_instruction_t{
                    .instance = this,
                    .target   = target,
                    .damage   = std::move(ours),
                });
            }
        }

        void render(const wf::scene::render_instruction_t& data) override
        {
            self->render(data);
        }
    };

    void gen_render_instances(std::vector<wf::scene::render_instance_uptr>& instances,
        wf::scene::damage_callback push_damage, wf::output_t *output = nullptr) override
    {
        instances.push_back(std::make_unique<render_instance_t>(this, push_damage));
    }

    wf::geometry_t get_bounding_box() override
    {
        // The shadow reaches outside the window.
        const int e = shadow_t::extent;
        auto o = get_offset();
        return wf::construct_box(wf::pointf_t{o.x - e, o.y - e},
            wf::dimensions_t{size.width + 2 * e, size.height + 2 * e});
    }

    // Input -----------------------------------------------------------------------------------------------------
    // Positions are from the bar's top left (the decoration's), as in Wayfire's own plugin.

    /** The resize edges at p: in the 1 px edge or the grip outside it, with the corners taking both. None while
     *  maximised or tiled. */
    uint32_t edges_at(wf::pointf_t p)
    {
        if (fullscreen || tiled())
        {
            return 0;
        }

        const double w = size.width, h = size.height, corner = 16;
        uint32_t edges = 0;
        if (p.x < edge)
        {
            edges |= WLR_EDGE_LEFT;
        } else if (p.x >= w - edge)
        {
            edges |= WLR_EDGE_RIGHT;
        }

        if (p.y < 0)
        {
            edges |= WLR_EDGE_TOP;
        } else if (p.y >= h - edge)
        {
            edges |= WLR_EDGE_BOTTOM;
        }

        if (!edges)
        {
            return 0;
        }

        if (edges & (WLR_EDGE_LEFT | WLR_EDGE_RIGHT))
        {
            if (p.y < corner)
            {
                edges |= WLR_EDGE_TOP;
            } else if (p.y >= h - corner)
            {
                edges |= WLR_EDGE_BOTTOM;
            }
        }

        if (edges & (WLR_EDGE_TOP | WLR_EDGE_BOTTOM))
        {
            if (p.x < corner)
            {
                edges |= WLR_EDGE_LEFT;
            } else if (p.x >= w - corner)
            {
                edges |= WLR_EDGE_RIGHT;
            }
        }

        return edges;
    }

    bool in_bar(wf::pointf_t p)
    {
        return p.x >= edge && p.x < size.width - edge && p.y >= 0 && p.y < metrics.title_height;
    }

    int button_at(wf::pointf_t p)
    {
        for (size_t i = 0; i < layout.buttons.size(); i++)
        {
            // A dot takes the pointer a little outside its circle, as small as it is.
            auto b = layout.buttons[i];
            const double pad = shared().look.dots ? 4 : 0;
            if ((p.x >= b.x - pad) && (p.x < b.x + b.w + pad) && (p.y >= b.y - pad) && (p.y < b.y + b.h + pad))
            {
                return i;
            }
        }

        return -1;
    }

    /** Whether p is ours to handle: the bar, the edge, or the grip outside it. */
    bool ours(wf::pointf_t p)
    {
        if (fullscreen)
        {
            return false;
        }

        const double g = tiled() ? 0 : grip;
        const bool outer = p.x >= -g && p.x < size.width + g && p.y >= -g && p.y < size.height + g;
        const bool client = p.x >= edge && p.x < size.width - edge && p.y >= metrics.title_height &&
            p.y < size.height - edge;
        return outer && !client;
    }

    std::optional<wf::scene::input_node_t> find_node_at(const wf::pointf_t& at) override
    {
        auto view = _view.lock();
        wf::pointf_t local = at - get_offset();
        if (view && view->is_mapped() && ours(local))
        {
            return wf::scene::input_node_t{.node = this, .local_coords = local};
        }

        return {};
    }

    wf::pointer_interaction_t& pointer_interaction() override
    {
        return *this;
    }

    wf::touch_interaction_t& touch_interaction() override
    {
        return *this;
    }

    void set_hover(int hovered, bool group)
    {
        if ((hovered != state.hovered) || (group != state.group_hovered))
        {
            state.hovered = hovered;
            state.group_hovered = group;
            damage_all();
        }
    }

    void motion(wf::pointf_t p)
    {
        pointer = p;
        const bool group = shared().look.dots && in_bar(p) && p.x >= layout.group_x0 && p.x < layout.group_x1;
        set_hover(in_bar(p) ? button_at(p) : -1, group);
        if (grabbed && (state.pressed < 0) &&
            ((std::abs(p.x - grab_origin.x) > 2) || (std::abs(p.y - grab_origin.y) > 2)))
        {
            grabbed = false;
            if (auto view = _view.lock())
            {
                wf::get_core().default_wm->move_request(view);
            }

            return;
        }

        const uint32_t edges = edges_at(p);
        wf::get_core().set_cursor(edges ? wlr_xcursor_get_resize_name((wlr_edges)edges) : "default");
    }

    void press(bool pressed, uint32_t button)
    {
        auto view = _view.lock();
        if (!view || !pointer)
        {
            return;
        }

        const auto p = *pointer;
        if (pressed)
        {
            if (const uint32_t edges = edges_at(p); edges && (button == BTN_LEFT))
            {
                wf::get_core().default_wm->resize_request(view, edges);
                return;
            }

            const int b = in_bar(p) ? button_at(p) : -1;
            if (b >= 0)
            {
                state.pressed = b;
                damage_all();
                return;
            }

            if (in_bar(p) && (button == BTN_LEFT))
            {
                if (double_click.is_connected())
                {
                    double_click_at_release = true;
                } else
                {
                    double_click.set_timeout(300, [] () {});
                }

                grabbed     = true;
                grab_origin = p;
            }

            return;
        }

        grabbed = false;
        if (double_click_at_release)
        {
            double_click_at_release = false;
            if (button == BTN_LEFT)
            {
                toggle_maximize(view);
            }

            return;
        }

        if (state.pressed >= 0)
        {
            const int b = state.pressed;
            state.pressed = -1;
            damage_all();
            if ((button_at(p) == b) && in_bar(p) && (button == BTN_LEFT))
            {
                switch (layout.buttons[b].kind)
                {
                  case BUTTON_CLOSE:
                    view->close();
                    break;

                  case BUTTON_MAXIMIZE:
                    toggle_maximize(view);
                    break;

                  case BUTTON_MINIMIZE:
                    set_hover(-1, false);
                    wf::get_core().default_wm->minimize_request(view, true);
                    break;
                }
            }
        }
    }

    void toggle_maximize(wayfire_toplevel_view view)
    {
        const bool on = view->pending_tiled_edges() == wf::TILED_EDGES_ALL;
        wf::get_core().default_wm->tile_request(view, on ? 0 : wf::TILED_EDGES_ALL);
    }

    void handle_pointer_enter(wf::pointf_t p) override
    {
        motion(p - get_offset());
    }

    void handle_pointer_leave() override
    {
        pointer.reset();
        grabbed = false;
        if (state.pressed >= 0)
        {
            state.pressed = -1;
            damage_all();
        }

        set_hover(-1, false);
    }

    void handle_pointer_motion(wf::pointf_t to, uint32_t) override
    {
        motion(to - get_offset());
    }

    void handle_pointer_button(const wlr_pointer_button_event& ev) override
    {
        press(ev.state == WL_POINTER_BUTTON_STATE_PRESSED, ev.button);
    }

    void handle_touch_down(uint32_t, int, wf::pointf_t position) override
    {
        motion(position - get_offset());
        press(true, BTN_LEFT);
    }

    void handle_touch_up(uint32_t, int, wf::pointf_t) override
    {
        press(false, BTN_LEFT);
        handle_pointer_leave();
    }

    void handle_touch_motion(uint32_t, int, wf::pointf_t position) override
    {
        motion(position - get_offset());
    }

    // Size ------------------------------------------------------------------------------------------------------

    void resize(wf::dimensions_t dims)
    {
        auto view = _view.lock();
        if (!view)
        {
            return;
        }

        view->damage();
        size = dims;
        relayout();
        view->damage();
    }
};

/** Kept on a toplevel while it is decorated: owns the node and keeps it in step with the view. */
class decorator_t : public wf::custom_data_t
{
    wayfire_toplevel_view view;
    std::shared_ptr<decor_node_t> node;

    wf::signal::connection_t<wf::view_activated_state_signal> on_activated = [=, this] (auto)
    {
        node->damage_all();
    };
    wf::signal::connection_t<wf::view_geometry_changed_signal> on_geometry = [=, this] (auto)
    {
        node->resize(wf::dimensions(view->get_geometry()));
    };
    wf::signal::connection_t<wf::view_fullscreen_signal> on_fullscreen = [=, this] (auto)
    {
        node->fullscreen = view->toplevel()->current().fullscreen;
        node->resize(wf::dimensions(view->get_geometry()));
    };
    wf::signal::connection_t<wf::view_tiled_signal> on_tiled = [=, this] (auto)
    {
        node->damage_all();
    };

  public:
    decorator_t(wayfire_toplevel_view view, int title_height) : view(view)
    {
        node = std::make_shared<decor_node_t>(view, title_height);
        node->fullscreen = view->toplevel()->current().fullscreen;
        node->resize(wf::dimensions(view->get_pending_geometry()));
        wf::scene::add_back(view->get_surface_root_node(), node);
        view->connect(&on_activated);
        view->connect(&on_geometry);
        view->connect(&on_fullscreen);
        view->connect(&on_tiled);
    }

    ~decorator_t()
    {
        wf::scene::remove_child(node);
    }

    wf::decoration_margins_t get_margins(const wf::toplevel_state_t& state)
    {
        if (state.fullscreen)
        {
            return {0, 0, 0, 0};
        }

        return wf::decoration_margins_t{
            .left   = (double)node->edge,
            .right  = (double)node->edge,
            .bottom = (double)node->edge,
            .top    = (double)node->metrics.title_height,
        };
    }
};
} // namespace autark_decor

class wayfire_autark_decor : public wf::plugin_interface_t
{
    wf::view_matcher_t ignore_views{"autark-decor/ignore_views"};
    wf::view_matcher_t forced_views{"autark-decor/forced_views"};
    wf::option_wrapper_t<int> title_height{"autark-decor/title_height"};
    wf::wl_timer<true> watch;

    using decorator_t = autark_decor::decorator_t;

    wf::signal::connection_t<wf::txn::new_transaction_signal> on_new_tx = [=, this] (wf::txn::new_transaction_signal *ev)
    {
        for (const auto& obj : ev->tx->get_objects())
        {
            if (auto toplevel = std::dynamic_pointer_cast<wf::toplevel_t>(obj))
            {
                if (auto deco = toplevel->get_data<decorator_t>())
                {
                    toplevel->pending().margins = deco->get_margins(toplevel->pending());
                    continue;
                }

                if (toplevel->current().mapped || !toplevel->pending().mapped)
                {
                    continue;
                }

                auto view = wf::find_view_for_toplevel(toplevel);
                wf::dassert(view != nullptr, "Mapping a toplevel means there must be a corresponding view!");
                if (should_decorate(view))
                {
                    decorate(view);
                }
            }
        }
    };

    wf::signal::connection_t<wf::view_decoration_state_updated_signal> on_decoration_state =
        [=, this] (wf::view_decoration_state_updated_signal *ev)
    {
        update(ev->view);
    };

    wf::signal::connection_t<wf::view_tiled_signal> on_view_tiled = [=, this] (wf::view_tiled_signal *ev)
    {
        update(ev->view);
    };

  public:
    void init() override
    {
        wf::get_core().connect(&on_decoration_state);
        wf::get_core().tx_manager->connect(&on_new_tx);
        wf::get_core().connect(&on_view_tiled);
        for (auto& view : wf::get_core().get_all_views())
        {
            update(view);
        }

        // theme.toml and the night flag, looked at once a second: a stat of two files. When the look changes, every
        // bar is drawn again.
        watch.set_timeout(1000, [] ()
        {
            auto& s = autark_decor::shared();
            auto stamp = autark_decor::look_t::stamp();
            if (stamp != s.stamp)
            {
                s.stamp = stamp;
                auto look = autark_decor::look_t::load();
                if (!(look == s.look))
                {
                    s.look = look;
                    s.generation++;
                    for (auto node : autark_decor::all_nodes)
                    {
                        node->relayout();
                        node->damage_all();
                    }
                }
            }

            return true;
        });
    }

    void fini() override
    {
        watch.disconnect();
        for (auto view : wf::get_core().get_all_views())
        {
            if (auto toplevel = wf::toplevel_cast(view))
            {
                undecorate(toplevel);
                wf::get_core().tx_manager->schedule_object(toplevel->toplevel());
            }
        }
    }

    bool should_decorate(wayfire_toplevel_view view)
    {
        return !ignore_views.matches(view) && (forced_views.matches(view) || view->should_be_decorated());
    }

    void decorate(wayfire_toplevel_view view)
    {
        auto toplevel = view->toplevel();
        toplevel->store_data(std::make_unique<decorator_t>(view, title_height));
        auto deco     = toplevel->get_data<decorator_t>();
        auto& pending = toplevel->pending();
        pending.margins = deco->get_margins(pending);
        if (!pending.fullscreen && !pending.tiled_edges)
        {
            pending.geometry = wf::expand_geometry_by_margins(pending.geometry, pending.margins);
            if (view->get_output())
            {
                pending.geometry = wf::clamp(pending.geometry, view->get_output()->workarea->get_workarea());
            }
        }
    }

    void undecorate(wayfire_toplevel_view view)
    {
        view->toplevel()->erase_data<decorator_t>();
        auto& pending = view->toplevel()->pending();
        if (!pending.fullscreen && !pending.tiled_edges)
        {
            pending.geometry = wf::shrink_geometry_by_margins(pending.geometry, pending.margins);
        }

        pending.margins = {0, 0, 0, 0};
    }

    void update(wayfire_view view)
    {
        if (auto toplevel = wf::toplevel_cast(view))
        {
            const bool wants = should_decorate(toplevel);
            if (wants != toplevel->toplevel()->has_data<decorator_t>())
            {
                if (wants)
                {
                    decorate(toplevel);
                } else
                {
                    undecorate(toplevel);
                }

                wf::get_core().tx_manager->schedule_object(toplevel->toplevel());
            }
        }
    }
};

DECLARE_WAYFIRE_PLUGIN(wayfire_autark_decor);
