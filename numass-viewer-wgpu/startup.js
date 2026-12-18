export default function startup() {
  const status = document.getElementById('startup');
  const mib = bytes => (bytes / 1048576).toFixed(1);
  function show(message) {
    if (status.getAttribute('role') !== 'alert') status.textContent = message;
  }
  return {
    onStart: () => show('Downloading NUMASS…'),
    onProgress: ({current, total}) => {
      if (current === total && total) show('Starting WebAssembly…');
      else show(`Downloading NUMASS: ${mib(current)} MiB`);
    },
    onSuccess: () => show('Starting the viewer…'),
    onFailure: window.startupFailed,
  };
}
