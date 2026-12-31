//! The bar's and the widgets' switches have rules of their own, and draw the knob as the apps' switches do: white when
//! off, the accent's text colour when on. GTK's own theme paints a picture over the knob, which hides a colour that is set
//! without taking the picture off.

fn declarations<'a>(css: &'a str, selector: &str) -> Vec<&'a str> {
    let start = css
        .find(&format!("\n{selector} {{"))
        .unwrap_or_else(|| panic!("no rule for {selector}"));
    let body = &css[start..];
    let body = &body[body.find('{').unwrap() + 1..body.find('}').unwrap()];
    body.split(';').map(str::trim).collect()
}

#[test]
fn a_switch_s_knob_is_the_same_in_the_bar_and_the_widgets_as_in_apps() {
    for (css, switch) in [
        (
            include_str!("../../autark-bar/src/bar.css"),
            "popover.panel switch",
        ),
        (
            include_str!("../../autark-notifyd/src/notifyd.css"),
            "popover.edit-widgets switch",
        ),
    ] {
        let off = declarations(css, &format!("{switch} slider"));
        for wanted in [
            "background-color: white",
            "background-image: none",
            "border: none",
        ] {
            assert!(off.contains(&wanted), "{switch} slider: {wanted}");
        }
        let on = declarations(css, &format!("{switch}:checked slider"));
        assert!(
            on.contains(&"background-color: @on_accent"),
            "{switch}:checked slider"
        );
    }
}
