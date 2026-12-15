define i32 @__inject_tpl(i32 %x) {
  %s = add i32 %x, 1
  ret i32 %s
}

define i32 @caller_inject(i32 %x) {
  %r = call i32 @__inject_tpl(i32 %x)
  ret i32 %r
}
