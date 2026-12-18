# 2970: band test uses the canvas card size

Decision: fix the test's geometry (`size: .s`) rather than the monitor, because the canvas
default is `.s` and the other geometry/canvas pairs in the file already use it.

Not verified here: the Swift test run happens through run_check. The regression file
format cannot hold a Swift test, so it is not listed there.
