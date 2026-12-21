# Autark's Wayfire title bars: libautark-decor.so and its options file, for Wayfire's plugin and metadata folders.
#
#   meson setup build plugins/autark-decor && ninja -C build    # build/libautark-decor.so
project('autark-decor', 'cpp', version: '0.1.0', default_options: ['cpp_std=c++20', 'warning_level=2'])

wayfire = dependency('wayfire')
deps = [
  wayfire,
  dependency('wf-config'),
  dependency('wlroots-0.20'),
  dependency('cairo'),
  dependency('pango'),
  dependency('pangocairo'),
]

# Wayfire's headers use wlroots' unstable API and its own config header.
add_project_arguments('-DWLR_USE_UNSTABLE', '-DWAYFIRE_PLUGIN', language: 'cpp')

shared_module('autark-decor', ['autark-decor.cpp', 'look.cpp'],
  dependencies: deps,
  install: true,
  install_dir: wayfire.get_variable(pkgconfig: 'plugindir'))

install_data('autark-decor.xml', install_dir: wayfire.get_variable(pkgconfig: 'metadatadir'))
