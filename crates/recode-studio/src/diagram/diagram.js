(() => {
  const svg = document.querySelector(".plot svg");
  const nodes = [...svg.querySelectorAll("[data-node]")];
  const edges = [...svg.querySelectorAll("[data-edge]")];
  function bring(id) {
    const near = new Set([id]);
    edges.forEach((edge) => {
      const touches = edge.dataset.from === id || edge.dataset.to === id;
      edge.classList.toggle("near", touches);
      if (touches) near.add(edge.dataset.from).add(edge.dataset.to);
    });
    nodes.forEach((node) => node.classList.toggle("near", near.has(node.dataset.node)));
    svg.classList.add("focus");
  }
  const rest = () => svg.classList.remove("focus");
  nodes.forEach((node) => {
    node.addEventListener("pointerenter", () => bring(node.dataset.node));
    node.addEventListener("pointerleave", rest);
    node.addEventListener("focus", () => bring(node.dataset.node));
    node.addEventListener("blur", rest);
  });
})();
