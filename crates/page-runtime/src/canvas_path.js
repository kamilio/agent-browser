(({geometrySlots,commandsOf,parseCanvasPath,fixMatrix2D,readMatrix2D,pathRadii,validRadii},DOMException) => {
    class Path2D {
        constructor(source=undefined) {
            const commands=commandsOf(source);
            geometrySlots.set(this,{type:'Path2D',commands:commands ? commands.slice() : source===undefined ? [] : parseCanvasPath(`${source}`)});
        }
        addPath(path,transform=undefined) {
            const dest=commandsOf(this), src=commandsOf(path);
            if (!dest || !src) throw new TypeError('Expected Path2D');
            const m=fixMatrix2D(readMatrix2D(transform,TypeError),TypeError);
            if (!m.every(Number.isFinite) || !src.length) return;
            const n=src.length; // self-add appends the original commands once.
            dest.push(['beginAdded',m]);
            for (let i=0;i<n;i++) dest.push(src[i]);
            dest.push(['endAdded']);
        }
    }
    for (const [name,count] of Object.entries({closePath:0,moveTo:2,lineTo:2,rect:4,roundRect:4,
            arc:5,arcTo:5,ellipse:7,quadraticCurveTo:4,bezierCurveTo:6})) {
        const method={[name](...args) {
            const commands=commandsOf(this);
            if (!commands || args.length<count) throw new TypeError('Invalid '+name+' call');
            const nums=args.slice(0,count).map(x=>+x);
            const corners=name==='roundRect' ? pathRadii(args[4]===undefined ? 0 : args[4],TypeError) : null;
            if (!nums.every(Number.isFinite)) return;
            if ((name==='arc' && nums[2]<0) || (name==='arcTo' && nums[4]<0) ||
                (name==='ellipse' && (nums[2]<0 || nums[3]<0)))
                throw new DOMException('Negative radius','IndexSizeError');
            if (corners) {
                if (!validRadii(corners,RangeError)) return;
                commands.push(['rounded',[...nums,corners]]);
            } else {
                if (name==='arc' || name==='ellipse') nums.push(Boolean(args[count]));
                commands.push([name,nums]);
            }
        }}[name];
        Object.defineProperty(method,'length',{value:count});
        Object.defineProperty(Path2D.prototype,name,{value:method,enumerable:true,writable:true,configurable:true});
    }
    Object.defineProperty(Path2D.prototype,'addPath',{enumerable:true});
    Object.defineProperty(Path2D.prototype,Symbol.toStringTag,{value:'Path2D',configurable:true});
    return Path2D;
})
