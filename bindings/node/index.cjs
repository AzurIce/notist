const native = require("./notist.node");
exports.compile = function compile(entry) {
  const result = native.compile(entry);
  if (!result.ok) return result;
  const { rendered, split, ...doc } = result;
  const body =
    doc.ir.ctor === "document" && !doc.ir.function
      ? doc.ir.children[0]
      : doc.ir;
  const items = split ? body.children : [body];
  return { ...doc, blocks: items.map((ir, i) => ({ ir, html: rendered[i] })) };
};
exports.componentProtocol = native.componentProtocol();
