define internal i32 @__ollvm_anti_0(i32 %x) #0 {
entry:
  %r = call i32 asm sideeffect alignstack inteldialect "movl $$42, $0", "=r,r,~{dirflag},~{fpsr},~{flags}"(i32 %x)
  %s = add i32 %r, %x
  ret i32 %s
}

define i32 @caller(i32 %x) {
  %r = call i32 @__ollvm_anti_0(i32 %x)
  ret i32 %r
}

define internal i32 @plain_fn(i32 %x) {
  %s = add i32 %x, 7
  ret i32 %s
}

define i32 @caller_plain(i32 %x) {
  %r = call i32 @plain_fn(i32 %x)
  ret i32 %r
}

define internal i32 @noinline_fn(i32 %x) #1 {
  %s = add i32 %x, 9
  ret i32 %s
}

define i32 @caller_noinline(i32 %x) {
  %r = call i32 @noinline_fn(i32 %x)
  ret i32 %r
}

define internal i32 @__dead_helper() {
  ret i32 11
}

define i32 @__ollvm_ext_0(i32 %x) #0 {
  %s = add i32 %x, 5
  ret i32 %s
}

define i32 @caller_ext(i32 %x) {
  %r = call i32 @__ollvm_ext_0(i32 %x)
  ret i32 %r
}

attributes #0 = { alwaysinline }
attributes #1 = { noinline }
