// iterations: 7049155
// Recursive calls: fib(32) makes 7,049,155 of them.
function fib(n) {
  if (n < 2) return n;
  return fib(n - 1) + fib(n - 2);
}
function main() {
  return fib(32);
}
