// iterations: 10000000
// Reads of own properties of objects that share a shape.
function main() {
  var points = [];
  for (var k = 0; k < 16; k++) points.push({ x: k, y: k * 2, z: k * 3 });
  var s = 0;
  for (var i = 0; i < 10000000; i++) {
    var p = points[i & 15];
    s = (s + p.x + p.z) % 1000003;
  }
  return s;
}
