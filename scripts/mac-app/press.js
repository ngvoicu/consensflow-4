// Finds buttons in the cf-desktop window named "ConsensFlow 4", and presses the one named
// argv[0] (exact name) when given; lists them otherwise. Only that process's window is touched:
// nothing is clicked by its place on the screen, where another app's window may be.
//
//   osascript -l JavaScript scripts/mac-app/press.js [<button name>]
function run(argv) {
  var se = Application("System Events");
  var proc = se.processes.byName("cf-desktop");
  var wins = proc.windows().filter(function (w) { return w.name() === "ConsensFlow 4"; });
  if (wins.length !== 1) return "windows named ConsensFlow 4: " + wins.length;
  var found = [];
  function walk(e, depth) {
    if (depth > 14) return;
    var kids;
    try { kids = e.uiElements(); } catch (x) { return; }
    for (var i = 0; i < kids.length; i++) {
      var k = kids[i], role = "", name = "";
      try { role = k.role(); } catch (x) {}
      try { name = k.name() || k.description() || ""; } catch (x) {}
      if (role === "AXButton") found.push({ el: k, name: name });
      walk(k, depth + 1);
    }
  }
  walk(wins[0], 0);
  if (argv.length === 0) return found.map(function (f) { return f.name; }).join(" | ");
  var hits = found.filter(function (f) { return f.name === argv[0]; });
  // The tree can hand the same button over by two ways: one button is one place and size.
  var where = function (f) { try { return JSON.stringify([f.el.position(), f.el.size()]); } catch (x) { return "?"; } };
  var places = hits.map(where).filter(function (p, i, all) { return all.indexOf(p) === i; });
  if (hits.length === 0 || places.length !== 1 || places[0] === "?") return "buttons named " + argv[0] + ": " + hits.length + " in " + places.length + " places (" + found.map(function (f) { return f.name; }).join(" | ") + ")";
  hits[0].el.actions.byName("AXPress").perform();
  return "pressed " + argv[0];
}
