// iterations: 2000000
// Objects made by a constructor that assigns three fields; most die young.
function Node(tag, parent) {
  this.tag = tag;
  this.parent = parent;
  this.children = null;
}
function main() {
  var keep = [];
  var last = null;
  for (var i = 0; i < 2000000; i++) {
    last = new Node(i, last && (i & 7) ? last : null);
    if ((i & 1023) === 0) keep.push(last);
  }
  return keep.length + last.tag;
}
