// iterations: 10000000
// One call of a two-argument function per iteration.
function add(a, b) {
  return a + b;
}
function main() {
  var s = 0;
  for (var i = 0; i < 10000000; i++) {
    s = add(s, i) % 1000003;
  }
  return s;
}
