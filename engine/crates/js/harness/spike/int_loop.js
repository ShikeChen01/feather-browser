// iterations: 20000000
// Integer arithmetic in a counted loop.
function main() {
  var s = 0;
  for (var i = 0; i < 20000000; i++) {
    s = (s + i * 3) % 1000003;
  }
  return s;
}
