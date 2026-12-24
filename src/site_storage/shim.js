(() => {
  document.currentScript.remove();
  const LIMIT = 1024 * 1024;
  const send = message => parent.postMessage(message, location.origin);

  const restore = () => {
    try {
      const { local, session } = JSON.parse(window.name);
      return { local: new Map(local), session: new Map(session) };
    } catch {
      return { local: new Map(), session: new Map() };
    }
  };
  const areas = restore();

  const publish = message => {
    window.name = JSON.stringify({ local: [...areas.local], session: [...areas.session] });
    send(message);
  };

  const sizeWithout = (items, skipped) => {
    let size = 0;
    for (const [key, value] of items) if (key !== skipped) size += key.length + value.length;
    return size;
  };

  const storage = area => {
    const items = areas[area];
    const methods = {
      get length() { return items.size; },
      key: index => [...items.keys()][index] ?? null,
      getItem: key => items.get(String(key)) ?? null,
      setItem: (rawKey, rawValue) => {
        const key = String(rawKey), value = String(rawValue);
        if (sizeWithout(items, key) + key.length + value.length > LIMIT) {
          throw new DOMException("The site storage quota has been exceeded", "QuotaExceededError");
        }
        items.set(key, value);
        publish({ action: "set", area, key, value });
      },
      removeItem: rawKey => {
        const key = String(rawKey);
        if (items.delete(key)) publish({ action: "remove", area, key });
      },
      clear: () => {
        items.clear();
        publish({ action: "clear", area });
      },
    };
    const target = Object.create(Object.create(Storage.prototype, Object.getOwnPropertyDescriptors(methods)));
    return new Proxy(target, {
      get: (object, key) => (key in object ? Reflect.get(object, key) : items.get(key)),
      set: (_, key, value) => { methods.setItem(key, value); return true; },
      has: (object, key) => key in object || items.has(key),
      deleteProperty: (_, key) => { methods.removeItem(key); return true; },
      ownKeys: () => [...items.keys()],
      getOwnPropertyDescriptor: (_, key) =>
        items.has(key) ? { value: items.get(key), writable: true, enumerable: true, configurable: true } : undefined,
    });
  };

  for (const [property, area] of [["localStorage", "local"], ["sessionStorage", "session"]]) {
    Object.defineProperty(window, property, { value: storage(area), configurable: true, enumerable: true });
  }

  const withoutHash = url => url.split("#")[0];
  const leavesPage = link => {
    const samePage = link.href.includes("#") && withoutHash(link.href) === withoutHash(location.href);
    return /^https?:$/.test(link.protocol) && !samePage;
  };
  addEventListener("click", event => {
    const link = event.target.closest?.("a[href]:not([target]):not([download])");
    if (link && !event.defaultPrevented && leavesPage(link)) link.target = "_top";
  });

  const sendHead = () => {
    send({ action: "title", title: document.title });
    const icon = document.querySelector('link[rel~="icon" i][href]');
    if (icon) send({ action: "icon", href: icon.href });
  };
  addEventListener("hashchange", () => send({ action: "hash", hash: location.hash.slice(1) }));
  addEventListener("DOMContentLoaded", () => {
    sendHead();
    new MutationObserver(sendHead).observe(document.head, { childList: true, subtree: true, characterData: true, attributes: true });
  });
})();
