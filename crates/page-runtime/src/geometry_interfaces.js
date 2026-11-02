((ops,getRect,TypeError,DOMException,parseTransformList) => {
    const {geometryGet,geometrySet,pointInit,readMatrix2D,fixMatrix2D,rectInit}=ops;
    const {min,max}=Math;
    function pointData(value,mutable=false) {
        const p=geometryGet(value);
        if (p?.type!=='DOMPoint' && (mutable || p?.type!=='DOMPointReadOnly')) throw new TypeError('Expected DOMPoint');
        return p;
    }
    function fromPoint(C,v) {
        const {x,y,z,w}=pointInit(v,TypeError);
        return new C(x,y,z,w);
    }
    class DOMPointReadOnly {
        constructor(x=0,y=0,z=0,w=1) {
            geometrySet(this,{type:'DOMPointReadOnly',x:+x,y:+y,z:+z,w:+w});
        }
        static fromPoint(v=undefined) {return fromPoint(DOMPointReadOnly,v);}
        matrixTransform(m=undefined) {const p=pointData(this); return transformPoint(matrixInit(m),p,DOMPoint);}
        toJSON() {const {x,y,z,w}=pointData(this); return {x,y,z,w};}
    }
    class DOMPoint extends DOMPointReadOnly {
        constructor(x=0,y=0,z=0,w=1) {super(x,y,z,w);geometryGet(this).type='DOMPoint';}
        static fromPoint(v=undefined) {return fromPoint(DOMPoint,v);}
    }
    for (const key of ['x','y','z','w']) {
        Object.defineProperty(DOMPointReadOnly.prototype,key,{configurable:true,enumerable:true,get(){return pointData(this)[key];}});
        Object.defineProperty(DOMPoint.prototype,key,{configurable:true,enumerable:true,
            get(){return pointData(this,true)[key];},set(v){pointData(this,true)[key]=+v;}});
    }
    function quadPoints(v) {
        const q=geometryGet(v);
        if (q?.type!=='DOMQuad') throw new TypeError('Expected DOMQuad');
        return q.points;
    }
    class DOMQuad {
        constructor(p1=undefined,p2=undefined,p3=undefined,p4=undefined) {
            geometrySet(this,{type:'DOMQuad',points:[p1,p2,p3,p4].map(p=>fromPoint(DOMPoint,p))});
        }
        static fromRect(v=undefined) {
            const [x,y,width,height]=rectInit(v,TypeError);
            return new DOMQuad({x,y},{x:x+width,y},{x:x+width,y:y+height},{x,y:y+height});
        }
        static fromQuad(v=undefined) {
            if (v!=null && typeof v!=='object' && typeof v!=='function') throw new TypeError('Expected DOMQuadInit');
            const q=Object.create(DOMQuad.prototype);
            geometrySet(q,{type:'DOMQuad',points:['p1','p2','p3','p4'].map(k=>fromPoint(DOMPoint,v?.[k]))});
            return q;
        }
        get p1(){return quadPoints(this)[0];}
        get p2(){return quadPoints(this)[1];}
        get p3(){return quadPoints(this)[2];}
        get p4(){return quadPoints(this)[3];}
        getBounds() {
            const p=quadPoints(this), xs=p.map(v=>geometryGet(v).x), ys=p.map(v=>geometryGet(v).y);
            const x=min(...xs), y=min(...ys);
            return new (getRect())(x,y,max(...xs)-x,max(...ys)-y);
        }
        toJSON() {
            const [p1,p2,p3,p4]=quadPoints(this);
            return {p1,p2,p3,p4};
        }
    }
    for (const C of [DOMPointReadOnly,DOMPoint,DOMQuad]) {
        for (const key of Object.getOwnPropertyNames(C.prototype))
            if (key!=='constructor') Object.defineProperty(C.prototype,key,{enumerable:true});
        for (const name of ['fromRect','fromPoint','fromQuad'])
            if (Object.hasOwn(C,name)) Object.defineProperty(C,name,{enumerable:true});
        Object.defineProperty(C.prototype,Symbol.toStringTag,{value:C.name,configurable:true});
    }
    const affineIndices=[0,1,4,5,12,13];
    const matrixKeys=Array.from({length:16},(_,i)=>'m'+(1+(i>>2))+(1+(i%4)));
    const matrixIdentity=matrixKeys.map((_,i)=>i%5===0 ? 1 : 0);
    function matrixInit(v) {
        const initial=readMatrix2D(v,TypeError), flag=v?.is2D, values=matrixIdentity.slice();
        let flat=true;
        for(let i=0;i<16;i++) if (!affineIndices.includes(i)) {
            const val=v?.[matrixKeys[i]];
            if (val!==undefined) values[i]=+val;
            if (values[i]!==matrixIdentity[i]) flat=false;
        }
        const components=fixMatrix2D(initial,TypeError);
        affineIndices.forEach((j,i)=>values[j]=components[i]);
        if (flag && !flat) throw new TypeError('Matrix is not 2D');
        flat=flag===undefined ? flat : Boolean(flag);
        if (flat) for(let i=0;i<16;i++) if (!affineIndices.includes(i)) values[i]=matrixIdentity[i];
        return {values,flat};
    }
    function transformPoint({values:m,flat},{x,y,z,w},Point) {
        if (flat && z===0 && w===1) return new Point(x*m[0]+y*m[4]+m[12],x*m[1]+y*m[5]+m[13],0,1);
        const component=i=>x*m[i]+y*m[i+4]+z*m[i+8]+w*m[i+12];
        return new Point(component(0),component(1),component(2),component(3));
    }
    function matrixData(value,mutable=false) {
        const d=geometryGet(value);
        if (d?.type!=='DOMMatrix' && (mutable || d?.type!=='DOMMatrixReadOnly')) throw new TypeError('Expected DOMMatrix');
        return d;
    }
    function translateMatrix(m,x,y,z) {
        const data=matrixData(m,true), v=data.values;
        for (let i=0;i<4;i++) v[12+i]+=v[i]*x+v[4+i]*y+v[8+i]*z;
        if (z!==0) data.flat=false;
        return m;
    }
    // Matrices are column-major. A concatenated transform applies to column
    // vectors on the right, including the homogeneous translation coordinate.
    function product(left,right) {
        const out=new Array(16);
        for(let col=0;col<16;col+=4) for(let r=0;r<4;r++)
            out[col+r]=left[r]*right[col]+left[4+r]*right[col+1]+left[8+r]*right[col+2]+left[12+r]*right[col+3];
        return out;
    }
    function rotateAxis(data,x,y,z,degrees) {
        const len=Math.hypot(x,y,z);
        if (len===0) return;
        if (x!==0 || y!==0) data.flat=false;
        x/=len; y/=len; z/=len;
        const angle=degrees*Math.PI/180, c=Math.cos(angle), t=1-c, s=Math.sin(angle);
        if (x===0 && y===0) {
            data.values=product(data.values,[c,s*z,0,0,-s*z,c,0,0,0,0,1,0,0,0,0,1]);
            return;
        }
        data.values=product(data.values,[
            t*x*x+c,t*x*y+s*z,t*x*z-s*y,0,
            t*x*y-s*z,t*y*y+c,t*y*z+s*x,0,
            t*x*z+s*y,t*y*z-s*x,t*z*z+c,0, 0,0,0,1]);
    }
    function invert(data) {
        const m=data.values.slice(), inv=matrixIdentity.slice();
        // An affine matrix only needs the inverse basis and the transformed
        // translation. Use pivoted elimination below for projective matrices
        // or when the cofactors overflow or underflow.
        if (m[3]===0 && m[7]===0 && m[11]===0 && m[15]===1) {
            const [a,b,c,,d,e,f,,g,h,i,,x,y,z]=m;
            const A=e*i-f*h,B=c*h-b*i,C=b*f-c*e,D=f*g-d*i,E=a*i-c*g,F=c*d-a*f,
                G=d*h-e*g,H=b*g-a*h,I=a*e-b*d,det=a*A+d*B+g*C;
            if (det && Number.isFinite(det)) {
                data.values=[A/det,B/det,C/det,0,D/det,E/det,F/det,0,G/det,H/det,I/det,0,
                    -(A*x+D*y+G*z)/det,-(B*x+E*y+H*z)/det,-(C*x+F*y+I*z)/det,1];
                return;
            }
        }
        // Eliminate each column using the largest available pivot.
        for(let c=0;c<4;c++) {
            let pivot=c;
            for(let i=c+1;i<4;i++) if (Math.abs(m[4*c+i])>Math.abs(m[4*c+pivot])) pivot=i;
            const v=m[4*c+pivot];
            if (!v || !Number.isFinite(v)) {data.values=inv.fill(NaN);data.flat=false;return;}
            for(let j=0;j<16;j+=4) {
                if (pivot!==c) {
                    [m[j+c],m[j+pivot]]=[m[j+pivot],m[j+c]];
                    [inv[j+c],inv[j+pivot]]=[inv[j+pivot],inv[j+c]];
                }
                m[j+c]/=v; inv[j+c]/=v;
            }
            for(let i=0;i<4;i++) if (i!==c) {
                const f=m[4*c+i];
                for(let j=0;j<16;j+=4) {m[j+i]-=f*m[j+c];inv[j+i]-=f*inv[j+c];}
            }
        }
        data.values=inv;
    }
    function parseTransform(raw) {
        const list=parseTransformList(raw);
        if (!list) throw new DOMException('Invalid transform','SyntaxError');
        const data={values:matrixIdentity.slice(),flat:true};
        for (const [name,args] of list) {
            const [x,y,z,angle]=args, m=matrixIdentity.slice();
            if (name==='matrix') affineIndices.forEach((j,i)=>m[j]=args[i]);
            else if (name==='matrix3d') {data.values=list.length===1 ? args : product(data.values,args);data.flat=false;continue;}
            else if (name.startsWith('translate')) {
                m[12]=name==='translatey'||name==='translatez' ? 0 : x;
                m[13]=name==='translatey' ? x : y??0;
                m[14]=name==='translatez' ? x : z??0;
            } else if (name.startsWith('scale')) {
                m[0]=name==='scaley'||name==='scalez' ? 1 : x;
                m[5]=name==='scaley' ? x : y??(name==='scale' ? x : 1);
                m[10]=name==='scalez' ? x : z??1;
            } else if (name.startsWith('rotate')) {
                if (name!=='rotate') data.flat=false;
                if (name==='rotate3d') rotateAxis(data,x,y,z,angle);
                else rotateAxis(data,+(name==='rotatex'),+(name==='rotatey'),+(name==='rotate'||name==='rotatez'),x);
                continue;
            } else if (name==='perspective') {
                data.flat=false;
                if (x!==undefined) m[11]=-1/Math.max(x,1);
            } else {
                if (name!=='skewy') m[4]=Math.tan(x*Math.PI/180);
                if (name!=='skewx') m[1]=Math.tan((name==='skewy' ? x : y??0)*Math.PI/180);
            }
            if (name.endsWith('3d') || name.endsWith('z')) data.flat=false;
            data.values=list.length===1 ? m : product(data.values,m);
        }
        return data;
    }
    const PageMatrixReadOnly=class DOMMatrixReadOnly {
        constructor(init=undefined) {
            let values=matrixIdentity.slice(), flat=true;
            if (init!==undefined) {
                let seq;
                if (init!==null && typeof init==='object' && typeof init[Symbol.iterator]==='function')
                    seq=Array.from(init,x=>+x);
                else {
                    const raw=`${init}`;
                    if (!parseTransformList) throw new TypeError('CSS transform strings require a Window');
                    const data=parseTransform(raw);
                    geometrySet(this,{type:'DOMMatrixReadOnly',values:data.values,flat:data.flat});
                    return;
                }
                if (seq.length===6) affineIndices.forEach((j,i)=>values[j]=seq[i]);
                else if (seq.length===16) {values=seq;flat=false;}
                else throw new TypeError('Expected six or sixteen matrix components');
            }
            geometrySet(this,{type:'DOMMatrixReadOnly',values,flat});
        }
        transformPoint(p=undefined) {
            const m=matrixData(this);
            return transformPoint(m,pointInit(p,TypeError),DOMPoint);
        }
        scaleNonUniform(x=1,y=1) {return scaleCopy(this,x,y);}
        flipX() {return scaleCopy(this,-1,1);}
        flipY() {return scaleCopy(this,1,-1);}
        toJSON() {
            const {values,flat}=matrixData(this), result={};
            affineIndices.forEach((j,i)=>result['abcdef'[i]]=values[j]);
            matrixKeys.forEach((k,i)=>result[k]=values[i]);
            result.is2D=flat;result.isIdentity=values.every((n,i)=>n===matrixIdentity[i]);
            return result;
        }
        get is2D() {return matrixData(this).flat;}
        get isIdentity() {return matrixData(this).values.every((x,i)=>x===matrixIdentity[i]);}
        toFloat32Array() {return new Float32Array(matrixData(this).values);}
        toFloat64Array() {return new Float64Array(matrixData(this).values);}
        toString() {
            const {values,flat}=matrixData(this);
            if (!values.every(Number.isFinite)) throw new DOMException('Non-finite matrix','InvalidStateError');
            return flat ? 'matrix('+affineIndices.map(i=>values[i]).join(', ')+')' : 'matrix3d('+values.join(', ')+')';
        }
    };
    const PageMatrix=class DOMMatrix extends PageMatrixReadOnly {
        constructor(init=undefined) {super(init);geometryGet(this).type='DOMMatrix';}
        setMatrixValue(value) {
            const data=matrixData(this,true);
            if (!arguments.length) throw new TypeError('Expected a transform string');
            const parsed=parseTransform(`${value}`);
            data.values=parsed.values;data.flat=parsed.flat;return this;
        }
        translateSelf(tx=0,ty=0,tz=0) { return translateMatrix(this,+tx,+ty,+tz); }
        multiplySelf(other=undefined) {
            const rhs=matrixInit(other), d=matrixData(this,true);
            d.values=product(d.values,rhs.values);d.flat=d.flat&&rhs.flat;return this;
        }
        preMultiplySelf(other=undefined) {
            const lhs=matrixInit(other), d=matrixData(this,true);
            d.values=product(lhs.values,d.values);d.flat=d.flat&&lhs.flat;return this;
        }
        scaleSelf(x=1,y=undefined,z=1,ox=0,oy=0,oz=0) {
            x=+x;y=y===undefined ? x : +y;z=+z;ox=+ox;oy=+oy;oz=+oz;
            const d=matrixData(this,true), m=d.values;
            if (ox || oy || oz) translateMatrix(this,ox,oy,oz);
            for(let i=0;i<4;i++) {m[i]*=x; m[4+i]*=y; m[8+i]*=z;}
            if (z!==1 || oz!==0) d.flat=false;
            if (ox || oy || oz) translateMatrix(this,-ox,-oy,-oz);
            return this;
        }
        scale3dSelf(s=1,x=0,y=0,z=0) {s=+s;return scaleSelf.call(this,s,s,s,x,y,z);}
        rotateSelf(x=0,y=undefined,z=undefined) {
            x=+x;
            if (y===undefined && z===undefined) {z=x; x=0;}
            y=y===undefined ? 0 : +y; z=z===undefined ? 0 : +z;
            const data=matrixData(this,true);
            if (z!==0) rotateAxis(data,0,0,1,z);
            if (y!==0) rotateAxis(data,0,1,0,y);
            if (x!==0) rotateAxis(data,1,0,0,x);
            return this;
        }
        rotateFromVectorSelf(x=0,y=0) {
            x=+x;y=+y;
            rotateAxis(matrixData(this,true),0,0,1,(x===0 && y===0) ? 0 : Math.atan2(y,x)*180/Math.PI);
            return this;
        }
        rotateAxisAngleSelf(x=0,y=0,z=0,angle=0) {rotateAxis(matrixData(this,true),+x,+y,+z,+angle);return this;}
        skewXSelf(angle=0) {return skewMatrix(this,+angle,4,0);}
        skewYSelf(angle=0) {return skewMatrix(this,+angle,0,4);}
        invertSelf() {invert(matrixData(this,true));return this;}
    };
    function skewMatrix(m,angle,to,from) {
        const t=Math.tan(angle*Math.PI/180), v=matrixData(m,true).values;
        for(let i=0;i<4;i++) v[to+i]+=t*v[from+i];
        return m;
    }
    function copyMatrix(source) {
        const {values,flat}=matrixData(source), result=new PageMatrix();
        geometrySet(result,{type:'DOMMatrix',values:values.slice(),flat});
        return result;
    }
    const scaleSelf=PageMatrix.prototype.scaleSelf;
    const scaleCopy=(m,x,y)=>scaleSelf.call(copyMatrix(m),x,y);
    for (const key of ['multiply','translate','scale','scale3d','rotate','rotateFromVector','rotateAxisAngle','skewX','skewY','inverse']) {
        const mutate=PageMatrix.prototype[key==='inverse' ? 'invertSelf' : key+'Self'];
        Object.defineProperty(PageMatrixReadOnly.prototype,key,{enumerable:true,writable:true,configurable:true,
            value:{[key](...args){return mutate.apply(copyMatrix(this),args);}}[key]});
    }
    for (const [name,i] of [...matrixKeys.map((n,i)=>[n,i]), ...affineIndices.map((j,i)=>['abcdef'[i],j])]) {
        const attr={enumerable:true,configurable:true,get(){return matrixData(this).values[i];}};
        Object.defineProperty(PageMatrixReadOnly.prototype,name,attr);
        Object.defineProperty(PageMatrix.prototype,name,{...attr,get(){return matrixData(this,true).values[i];},set(v){
            const data=matrixData(this,true), n=+v; data.values[i]=n;
            if (!affineIndices.includes(i) && n!==matrixIdentity[i]) data.flat=false;
        }});
    }
    const typedTag=Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Float32Array.prototype),Symbol.toStringTag).get;
    const typedValues=Function.prototype.call.bind(Object.getPrototypeOf(Float32Array.prototype).values);
    function fromTyped(C,array,tag) {
        if (typedTag.call(array)!==tag) throw new TypeError('Expected '+tag);
        return new C(Array.from(typedValues(array)));
    }
    if (!parseTransformList) {
        delete PageMatrixReadOnly.prototype.toString;
        delete PageMatrix.prototype.setMatrixValue;
    }
    for (const C of [PageMatrixReadOnly,PageMatrix]) {
        const methods={
            fromMatrix(v=undefined) {
                const d=matrixInit(v), result=new C();
                Object.assign(geometryGet(result),d);
                return result;
            },
            fromFloat32Array(array){return fromTyped(C,array,'Float32Array');},
            fromFloat64Array(array){return fromTyped(C,array,'Float64Array');}
        };
        for (const key of Object.keys(methods))
            Object.defineProperty(C,key,{value:methods[key],configurable:true,writable:true,enumerable:true});
        for (const key of Object.getOwnPropertyNames(C.prototype))
            if (key!=='constructor') Object.defineProperty(C.prototype,key,{enumerable:true});
        Object.defineProperty(C.prototype,Symbol.toStringTag,{value:C.name,configurable:true});
    }
    return {__proto__:null, DOMMatrix:PageMatrix, SVGMatrix:PageMatrix, WebKitCSSMatrix:PageMatrix,
        DOMMatrixReadOnly:PageMatrixReadOnly, DOMPoint, SVGPoint:DOMPoint, DOMPointReadOnly, DOMQuad};
})
