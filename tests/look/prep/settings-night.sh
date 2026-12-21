# Settings' Appearance pane says where the Auto theme's night times come from: Night light's schedule. This writes the
# owner's own, a custom evening to morning, so the note under Theme names the times. SCHEDULE=sun|off with
# LATITUDE/LONGITUDE shows the other wordings.
mkdir -p "$XDG_CONFIG_HOME/autark"
case "${SCHEDULE:-custom}" in
  custom)
    printf 'schedule = "custom"\nfrom = "18:00"\nto = "07:00"\n' >"$XDG_CONFIG_HOME/autark/nightlight.toml"
    ;;
  *)
    {
      printf 'schedule = "%s"\n' "$SCHEDULE"
      [ -z "${LATITUDE:-}" ] || printf 'latitude = %s\n' "$LATITUDE"
      [ -z "${LONGITUDE:-}" ] || printf 'longitude = %s\n' "$LONGITUDE"
    } >"$XDG_CONFIG_HOME/autark/nightlight.toml"
    ;;
esac
