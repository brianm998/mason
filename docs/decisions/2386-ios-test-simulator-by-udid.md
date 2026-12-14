# 2386: iOS test simulator chosen by UDID

Device names change between runner images (`iPhone 16` is gone on macos-26), so the Makefile
resolves the first available iPhone at run time and passes its UDID. `ios.yml` is a protected
gate and needs no edit, because the choice lives in the Makefile.
