export function scrollable(node: HTMLElement) {
  const observer = new ResizeObserver(() => {
    node.tabIndex = node.scrollWidth > node.clientWidth ? 0 : -1;
  });
  observer.observe(node);
  if (node.firstElementChild) observer.observe(node.firstElementChild);
  return {destroy:()=>observer.disconnect()};
}
