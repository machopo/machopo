// Forty transactions of 100 ms each, one after another, in the database
// `d` of this page's site: how many completed and how many were aborted.
async function transactions() {
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('d');
    request.onupgradeneeded = () => request.result.createObjectStore('s');
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  let completed = 0, aborted = 0, first = '';
  for (let i = 0; i < 40; i++) {
    await new Promise(next => {
      let transaction;
      try {
        transaction = db.transaction('s', 'readwrite');
      } catch (error) {
        aborted++;
        first ||= 'threw ' + error.name;
        next();
        return;
      }
      const until = performance.now() + 100;
      const put = () => { if (performance.now() < until) transaction.objectStore('s').put(i, 'k').onsuccess = put; };
      put();
      transaction.oncomplete = () => { completed++; next(); };
      transaction.onabort = () => { aborted++; first ||= 'aborted: ' + (transaction.error && transaction.error.name); next(); };
    });
  }
  return completed + ' completed, ' + aborted + ' aborted' + (first ? ' (first ' + first + ')' : '');
}
