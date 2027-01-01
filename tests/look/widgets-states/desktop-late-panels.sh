# The bar and the dock come up after the widgets: the grid moves down from under them.
panels=no
after='clock session_run autark-bar; session_wait_view autark-bar 15; clock session_run autark-dock; session_wait_view autark-dock 15; sleep 2'
