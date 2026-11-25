// iterations: 20000000
// Floating-point arithmetic in a counted loop.
function main() {
  var x = 0.5;
  for (var i = 0; i < 20000000; i++) {
    x = x * 0.999999 + i * 0.25;
  }
  return x;
}
