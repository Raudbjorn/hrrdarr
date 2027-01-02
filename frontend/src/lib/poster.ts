import { fileBlob, installedFiles } from './api';

export function poster(node: HTMLImageElement, path: string) {
  if (!installedFiles()) { node.src = path; return; }
  const abort = new AbortController();
  let url: string | undefined;
  const observer = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    observer.disconnect();
    void fileBlob(path, abort.signal).then(file => {
      if (abort.signal.aborted) return;
      if (!file?.type.startsWith('image/')) { node.hidden = true; return; }
      url = URL.createObjectURL(file);
      node.src = url;
    });
  });
  observer.observe(node);
  return {
    destroy() {
      observer.disconnect();
      abort.abort();
      if (url) URL.revokeObjectURL(url);
    },
  };
}
