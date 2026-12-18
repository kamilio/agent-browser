(() => {
    const check = (value, message) => { if (!value) throw Error(message); };
    const sheet = document.createElement('style');
    sheet.textContent = '#enumeration-parent {--inherited: green; --invalid: initial} #enumeration-child {color:var(--inherited); --empty:; --cycle:var(--cycle)}';
    document.head.appendChild(sheet);
    const parent = document.createElement('div'), child = document.createElement('div');
    parent.id = 'enumeration-parent'; child.id = 'enumeration-child';
    parent.appendChild(child); document.body.appendChild(parent);
    const style = getComputedStyle(child), names = Array.from(style);
    check(style instanceof CSSStyleDeclaration && child.style instanceof CSSStyleDeclaration, 'Declaration interface');
    check(names.length > 50, 'Ordinary longhands must be enumerated');
    check(names.length === style.length && new Set(names).size === names.length, 'Length and unique indexes');
    check(names.includes('color') && names.includes('width') && names.includes('font-size'), 'Known longhands');
    check(!names.includes('margin') && !names.includes('font') && !names.includes('border'), 'Shorthands are not computed indexes');
    const ordinary = names.filter(name => !name.startsWith('-'));
    check(JSON.stringify(ordinary) === JSON.stringify([...ordinary].sort()), 'Ordinary properties sorted lexicographically');
    for (let i = 0; i < names.length; i++) {
        check(style[i] === names[i] && style.item(i) === names[i] && i in style, 'Indexed access and membership');
        check(Object.getOwnPropertyDescriptor(style, String(i)).enumerable, 'Indexed property descriptor');
    }
    check(style[names.length] === undefined && !(names.length in style), 'Missing index');
    check(style.item(names.length) === '' && style.item(-1) === '', 'Missing item is empty');
    check(Object.keys(style).filter(key => /^\d+$/.test(key)).length === names.length, 'Enumerable indexes');
    check(names.includes('--inherited') && names.includes('--empty'), 'Inherited and empty custom properties');
    check(style.getPropertyValue('--invalid') === '' && style.getPropertyValue('--cycle') === '', 'Invalid custom property values');
    check(style.color === 'rgb(0, 128, 0)', 'Initial computed value');
    const read = style.getPropertyValue;
    check(read.call(style, 'color') === style.color, 'Borrowed method uses its declaration receiver');
    let receiverError; try { read('color'); } catch (error) { receiverError = error.name; }
    check(receiverError === 'TypeError', 'Unbound method rejects a missing declaration receiver');
    child.style.width = '32px'; child.style.height = '16px';
    check(child.getBoundingClientRect().width === 32 && child.getClientRects()[0].height === 16, 'Geometry retains computed-style bridge compatibility');
    parent.style.setProperty('--inherited', 'blue');
    parent.style.setProperty('--later', 'present');
    check(style.color === 'rgb(0, 0, 255)' && Array.from(style).includes('--later'), 'Retained style sees ancestor changes');
    child.style.setProperty('--later', 'initial');
    check(style.getPropertyValue('--later') === '', 'Child invalid value masks inherited property');
    child.style.removeProperty('--later');
    check(Array.from(style).includes('--later'), 'Removal restores inherited property');
    const iterator = style[Symbol.iterator]();
    iterator.next(); child.style.setProperty('--iteration-added', 'yes');
    check(Array.from(iterator).includes('--iteration-added'), 'Iterator observes later property additions');
    const before = child.getAttribute('style');
    for (const action of [() => style.setProperty('color', 'red'), () => style.removeProperty('color'), () => {style.color='red'}, () => {style.cssText='color:red'}]) {
        let name; try { action(); } catch (error) {name=error.name;}
        check(name === 'NoModificationAllowedError', 'Computed declaration is read-only');
    }
    check(child.getAttribute('style') === before && style.color === 'rgb(0, 0, 255)', 'Read-only operations preserve style');
    check(style.cssText === '' && style.getPropertyPriority('color') === '' && style.parentRule === null, 'Computed declaration metadata');
    style.exampleExpando = 42;
    check(style.exampleExpando === 42, 'Ordinary expando allowed');
    child.remove();
    check(style.length === 0 && Array.from(style).length === 0, 'Detached element has no indexed computed properties');
    check(style.color === '' && style.width === '', 'Detached element has no computed values');
    parent.appendChild(child);
    check(style.length > 50 && Array.from(style).includes('--later'), 'Reattachment restores indexed computed properties');
    check(style.color === 'rgb(0, 0, 255)', 'Reattachment restores values');
    child.style.cssText = 'color:red; background-color:blue';
    check(Array.from(child.style).join(',') === 'color,background-color', 'Inline property iteration');
    check('0' in child.style && !('2' in child.style), 'Inline indexed membership');
    check(Object.keys(child.style).filter(key => /^\d+$/.test(key)).join(',') === '0,1', 'Inline enumerable indexes');
    child.style.removeProperty('color');
    check(Array.from(child.style).join(',') === 'background-color', 'Inline mutation updates indexes');
    sheet.remove(); parent.remove();
    return true;
})()
