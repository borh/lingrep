import {dependencyUnits, focusLayout, verticalArcs} from '../lingrep-web/question-ui/dependency.js';

function medianMs(run) {
  run();
  const samples = Array.from({length:9}, () => {
    const start = performance.now();
    let count = 0;
    do {
      run();
      count++;
    } while (performance.now() - start < 20);
    return (performance.now() - start) / count;
  });
  return samples.sort((a,b) => a-b)[4].toFixed(4);
}

for (const size of [32, 512]) {
  for (const shape of ['chain', 'fan']) {
    const tokens = Array.from({length:size}, (_,index) => ({
      index, attributes:{'dep.head':String(shape==='chain' ? index : Math.min(index,1)), 'dep.rel':'dep'},
    }));
    const units = dependencyUnits(tokens,null);
    const words = tokens.map(({index}) => ({index, roles:index%3 ? [] : ['r'], inSpan:true}));
    const vertical = medianMs(() => verticalArcs(tokens,words));
    const focus = medianMs(() => focusLayout(units,words));
    console.log(shape, size, 'words, vertical', vertical, 'ms, focus', focus, 'ms');
  }
}
