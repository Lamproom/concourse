-- Concourse in a Hyprland 0.55+ Lua config.
hl.bind("SUPER + D", hl.dsp.exec_cmd("concourse"), { description = "Open the launcher" })
hl.bind("SUPER + V", hl.dsp.exec_cmd("concourse files"), { description = "Find a file" })
hl.bind("SUPER + ALT + V", hl.dsp.exec_cmd("concourse clip"), { description = "Clipboard history" })
hl.bind("SUPER + O", hl.dsp.exec_cmd("concourse symbols"), { description = "Symbols and emoji" })
hl.bind("ALT + TAB", hl.dsp.exec_cmd("concourse toggle windows --alt-tab"), { description = "Switch windows" })
