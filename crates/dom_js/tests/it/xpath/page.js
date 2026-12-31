// The document `chrome.txt`'s expressions are evaluated in, and `ask`, which
// says an expression's value as text: the same script in Chrome and here.
while (document.firstChild) document.firstChild.remove();
document.appendChild(document.createElement('html'));
document.documentElement.innerHTML =
    '<head><title>T</title></head><body>' +
    '<div id="a" class="x y" data-q="1" lang="en">one<!--c--><b>two</b> three</div>' +
    '<p id="a">dup</p>' +
    '<svg id="s" viewBox="0 0 1 1"><path id="p" refX="1"/>' +
    '<a xlink:href="#p" xml:lang="fr-CA"><text>link</text></a></svg>' +
    '<ul id="u"><li>1</li><li class="m">2</li><li>3</li><li>10<ul><li>4</li></ul></li></ul>' +
    '<section><div><div><span>s1</span></div><span>s2</span></div>' +
    '<span title="p u">  s \n 3 </span></section>' +
    '<i></i><table><tbody><tr><td>5</td><td>6</td></tr><tr><td>x</td></tr></tbody></table>' +
    '</body>';
document.body.append(document.createProcessingInstruction('php', 'echo 1'), 'tail', 'end');
document.body.append(document.createElementNS('http://www.w3.org/1999/xhtml', 'Mixed'));
document.body.append(document.createElementNS('urn:n', 'n:thing'));
document.body.lastChild.setAttributeNS('urn:n', 'n:at', 'v');
document.body.lastChild.setAttribute('xmlns:n', 'urn:n');

// Each element's name with its number among those of that name.
var labels = new Map();
var counts = {};
function label(node) {
    switch (node.nodeType) {
        case 1: return labels.get(node);
        case 2: return (node.ownerElement ? label(node.ownerElement) : '') + '@' + node.name;
        case 3: return JSON.stringify(node.data);
        case 7: return '?' + node.target;
        case 8: return '!' + node.data;
        default: return node.nodeName;
    }
}
for (const element of document.getElementsByTagName('*')) {
    counts[element.tagName] = (counts[element.tagName] || 0) + 1;
    labels.set(element, element.tagName.toLowerCase() + counts[element.tagName]);
}
function at(name) {
    for (const [element, own] of labels) if (own === name) return element;
}

function nodesOf(expression, context, type) {
    const result = document.evaluate(expression, context, resolve, type);
    const nodes = [];
    if (type === 6 || type === 7) {
        for (let i = 0; i < result.snapshotLength; i++) nodes.push(result.snapshotItem(i));
    } else if (type === 8 || type === 9) {
        nodes.push(result.singleNodeValue);
    } else {
        for (let node; (node = result.iterateNext()); ) nodes.push(node);
    }
    return nodes;
}
function resolve(prefix) {
    return { h: 'http://www.w3.org/1999/xhtml', svg: 'http://www.w3.org/2000/svg', n: 'urn:n',
             xlink: 'http://www.w3.org/1999/xlink', xmlns: 'http://www.w3.org/2000/xmlns/',
             empty: '' }[prefix];
}
function thrown(what) {
    try { return String(what()); } catch (error) { return error.name; }
}
// `context` is what `at` or `document` gives, or a step from it.
function ask(context, expression) {
    try {
        const node = eval(context);
        const result = document.evaluate(expression, node, resolve, 0);
        switch (result.resultType) {
            case 1: return 'number ' + (Object.is(result.numberValue, -0) ? '-0' : result.numberValue);
            case 2: return 'string ' + JSON.stringify(result.stringValue);
            case 3: return 'boolean ' + result.booleanValue;
        }
        const unordered = nodesOf(expression, node, 4).map(label).join(' ');
        const ordered = nodesOf(expression, node, 7);
        const same = (nodes, others) => nodes.length === others.length && nodes.every((n, i) => n === others[i]);
        if (!same(ordered, nodesOf(expression, node, 5)) ||
            !same(nodesOf(expression, node, 4), nodesOf(expression, node, 6))) {
            return 'inconsistent';
        }
        // What stops early gives the same as what doesn't.
        const [any] = nodesOf(expression, node, 8);
        const [first] = nodesOf(expression, node, 9);
        const truth = document.evaluate(expression, node, resolve, 3).booleanValue;
        const string = document.evaluate(expression, node, resolve, 2).stringValue;
        const count = document.evaluate('count(' + expression + ')', node, resolve, 1).numberValue;
        if (first !== (ordered[0] || null) || truth !== ordered.length > 0 || count !== ordered.length ||
            (any === null) !== (ordered.length === 0) || (any && !ordered.includes(any)) ||
            (ordered.length ? string !== document.evaluate('string()', first, null, 2).stringValue : string)) {
            return 'inconsistent';
        }
        const names = ordered.map(label).join(' ');
        return 'nodes ' + names + (unordered === names ? '' : ' | ' + unordered);
    } catch (error) {
        return error.name;
    }
}
