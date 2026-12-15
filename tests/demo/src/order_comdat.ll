$grp = comdat any

define linkonce_odr i32 @__comdat_tpl(i32 %x) #0 comdat($grp) {
  %s = add i32 %x, 3
  ret i32 %s
}

define linkonce_odr i32 @__comdat_other() comdat($grp) {
  ret i32 8
}

define i32 @caller_comdat(i32 %x) {
  %r = call i32 @__comdat_tpl(i32 %x)
  ret i32 %r
}

attributes #0 = { alwaysinline }
