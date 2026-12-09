# Premiere fixtures

`minimal/07_transitions.prproj` and the two files in `assets/` come from the py-premiere test
corpus (https://github.com/Pouf/py-premiere, `samples/models`), MIT licensed (see
`LICENSE-py-premiere.txt`). The project points at the assets with Windows paths that don't
exist here and with `..\assets\...` relative paths, so importing it checks that Razor finds the
media next to the project and relinks it (`dialogs/premiere.rs` tests).
