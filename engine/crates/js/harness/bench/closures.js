// iterations: 1000000
// Closures and strings made in a loop, as event-handler code does.
function main() {
  var handlers = [];
  var total = 0;
  for (var i = 0; i < 1000000; i++) {
    var label = 'item-' + (i % 1000);
    var f = function (e) { return label.length + e; };
    total = (total + f(i)) % 1000003;
    if ((i & 4095) === 0) handlers.push(f);
  }
  return total + handlers.length;
}
