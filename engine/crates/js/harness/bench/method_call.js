// iterations: 5000000
// A method found on the prototype of a class instance, called.
class Counter {
  constructor() { this.n = 0; this.step = 1; }
  bump(k) { this.n = (this.n + k * this.step) % 1000003; return this.n; }
}
function main() {
  var c = new Counter();
  var s = 0;
  for (var i = 0; i < 5000000; i++) s = c.bump(i);
  return s;
}
