# The Display page on the fake laptop: examples/fake_settings_display.rs answers for the displays and the night light;
# the file here is what the night light's rows read.
mkdir -p "$XDG_CONFIG_HOME/autark"
printf 'schedule = "sun"\nlatitude = 8.23\nlongitude = 124.25\n' >"$XDG_CONFIG_HOME/autark/nightlight.toml"
