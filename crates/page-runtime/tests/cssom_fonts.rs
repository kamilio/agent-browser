use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<body><canvas id='c'></canvas></body>",
        "https://fonts.test/",
        None,
    )
    .unwrap();
    page.evaluate(&format!("const c=document.getElementById('c'),s=c.style;function check(v,m){{if(!v)throw Error(m)}};{script}"), "cssom-fonts.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn font_assignment_replaces_all_controlled_longhands_and_preserves_other_properties() {
    check(
        r#"
        s.font='10px serif';s.fontSize='30px';s.font='20px Arial';
        check(s.fontSize==='20px' && getComputedStyle(c).fontSize==='20px','replacement order');
        s.setProperty('font-size','40px','important');s.fontWeight='bold';
        s.fontKerning='none';s.fontFeatureSettings='"liga" 0';s.fontVariant='small-caps';
        s.fontPalette='dark';s.fontSynthesis='none';s.color='red';s.font='24px Arial';
        check(s.fontSize==='24px' && s.getPropertyPriority('font-size')==='','replace important size');
        check(s.fontWeight==='normal' && s.fontVariantCaps==='normal','reset weight and caps');
        check(s.fontKerning==='auto' && s.fontFeatureSettings==='normal','reset-only properties');
        check(s.fontPalette==='dark' && s.fontSynthesis==='none' && s.color==='red','unrelated font properties');
        check(s.font==='24px Arial' && getComputedStyle(c).fontSize==='24px','new shorthand');
        const ctx=c.getContext('2d');ctx.font='2em Arial';check(ctx.font==='48px Arial','canvas observes new size');
        s.font={toString(){s.fontSize='50px';return '26px Arial'}};
        check(s.fontSize==='26px' && getComputedStyle(c).fontSize==='26px','conversion callback');
        let conversions=0;
        const name={toString(){conversions++;return 'font-size'}};
        s.setProperty(name,'28px');check(conversions===1,'convert property name once');
        conversions=0;check(s.getPropertyValue(name)==='28px' && conversions===1,'read converts property name once');
    "#,
    );
}

#[test]
fn font_readback_serialization_priorities_and_attribute_changes_stay_consistent() {
    check(
        r#"
        s.font='italic small-caps bold condensed 20px/1.5 "Times New Roman",serif';
        check(s.fontStyle==='italic' && s.fontWeight==='bold' && s.fontStretch==='condensed','longhand readback');
        check(s.fontVariant==='small-caps' && s.fontVariantCaps==='small-caps','variant readback');
        check(s.fontSize==='20px' && s.lineHeight==='1.5' && s.fontFamily==='"Times New Roman", serif','size and family');
        check(s.length===19 && s.item(0)==='font-style' && s[18]==='font-family','declaration names');
        s.fontSize='30px';check(s.font==='italic small-caps bold condensed 30px / 1.5 "Times New Roman", serif','updated shorthand');
        check(s.cssText==='font: '+s.font+';','shorthand serialization');
        s.setProperty('font-weight','900','important');
        check(s.font==='' && s.getPropertyPriority('font')==='','mixed priorities');
        s.setProperty('font','16px Arial','important');
        check(s.font==='16px Arial' && s.getPropertyPriority('font')==='important','uniform priority');
        for(let i=0;i<s.length;i++)check(s.getPropertyPriority(s.item(i))==='important','expanded priority');
        c.setAttribute('style','font:20px Arial !important; font-size:40px; color:blue');
        check(s.fontSize==='20px' && getComputedStyle(c).fontSize==='20px','declarative priority');
        c.setAttribute('style','font:22px Arial; font-size:40px !important');
        check(s.fontSize==='40px' && s.getPropertyPriority('font-size')==='important','external invalidation');
        s.font='inherit';check(s.font==='inherit' && s.fontSize==='inherit','wide keyword');
    "#,
    );
}

#[test]
fn font_removal_and_invalid_assignments_preserve_the_right_declarations() {
    check(
        r#"
        s.font='italic 20px Arial';s.fontSize='30px';s.color='red';
        const before=s.cssText;
        for(const value of ['invalid','default','20px','var(bad)','var(--size extra)','20px Arial !important',' ']) {
            s.font=value;check(s.cssText===before,'ignored invalid font '+value);
        }
        s.setProperty('font','24px Arial','bad');check(s.cssText===before,'invalid priority');
        check(s.removeProperty('font')==='','shorthand removal return');
        check(s.font==='' && s.fontSize==='' && s.fontWeight==='' && s.fontKerning==='','remove longhands');
        check(s.cssText==='color: red;' && getComputedStyle(c).fontSize==='16px','preserve other declarations');
        s.fontSize='30px';s.fontWeight='bold';s.font=null;
        check(s.fontSize==='' && s.fontWeight==='' && s.color==='red','remove separate longhands');
        const other=document.createElement('div');other.style.removeProperty('font');
        check(!other.hasAttribute('style'),'absent removal has no side effect');
        other.style.cssText='';check(other.hasAttribute('style'),'empty cssText creates attribute');
        other.style.cssText='font: 20px Arial;';check(other.style.fontSize==='20px','canonical cssText updates attribute');
        other.style.cssText='';check(other.getAttribute('style')==='','empty cssText removes declarations');
    "#,
    );
}

#[test]
fn font_declarations_keep_quoted_separators_comments_and_pending_variables() {
    check(
        r#"
        s.cssText='font:20px "a;b:!" ! /* priority */ important; color:red';
        check(s.fontFamily==='"a;b:!"' && s.getPropertyPriority('font')==='important','quoted separators');
        s.color='blue';check(s.fontFamily==='"a;b:!"','roundtrip family');
        s.cssText='--face:italic 22px Arial; font-size:40px !important';
        s.font='var(--face)';
        check(s.font==='var(--face)' && s.fontSize==='' && s.getPropertyPriority('font-size')==='','pending readback');
        check(getComputedStyle(c).fontSize==='22px','resolved pending shorthand');
        s.fontSize='30px';check(s.font==='' && s.fontSize==='30px','pending override');
        check(getComputedStyle(c).fontSize==='30px','pending override cascade');
        s.removeProperty('font');check(s.fontSize==='' && s.getPropertyValue('--face')==='italic 22px Arial','pending removal');
    "#,
    );
}

#[test]
fn font_shorthand_resets_inherited_and_stylesheet_font_features() {
    check(
        r#"
        const sheet=document.createElement('style');sheet.textContent='canvas { font-kerning:none; font-feature-settings:"liga" 0 }';document.head.appendChild(sheet);
        document.body.style.fontOpticalSizing='none';
        s.font='20px Arial';let computed=getComputedStyle(c);
        check(computed.fontKerning==='auto' && computed.fontOpticalSizing==='auto' && computed.fontFeatureSettings==='normal','cascade resets');
        s.font='inherit';computed=getComputedStyle(c);
        check(computed.fontOpticalSizing==='none','explicit inheritance');
        sheet.textContent='canvas { font-feature-settings:"liga" 0 !important }';
        s.font='24px Arial';check(getComputedStyle(c).fontFeatureSettings==='"liga" 0','important feature survives ordinary reset');
        s.setProperty('font','26px Arial','important');
        check(getComputedStyle(c).fontFeatureSettings==='normal','important shorthand resets feature');
    "#,
    );
}

#[test]
fn font_longhands_reject_invalid_values_without_losing_the_other_font_properties() {
    check(
        r#"
        s.font='20px Arial';const before=s.cssText;
        for(const [key,value] of [['font-size','bad'],['font-weight','0'],['font-style','bold'],['line-height','-1'],['font-family','Arial,'],['font-stretch','bad']]) {
            s.setProperty(key,value);check(s.cssText===before,'invalid longhand '+key);
        }
        s.fontStyle='ITALIC';s.fontWeight='BOLD';
        check(s.fontStyle==='italic' && s.fontWeight==='bold','keyword normalization');
        check(getComputedStyle(c).fontWeight==='700','computed keyword weight');
        s.fontVariantCaps='all-small-caps';
        check(s.font==='' && s.fontVariant==='all-small-caps','unrepresentable shorthand');
        check(getComputedStyle(c).fontVariantCaps==='all-small-caps','computed caps');
        check(s.fontSize==='20px' && getComputedStyle(c).fontSize==='20px','other longhands survive');
        s.removeProperty('font-size');
        check(s.fontSize==='' && s.fontFamily==='Arial' && getComputedStyle(c).fontSize==='16px','remove one longhand');
    "#,
    );
}

#[test]
fn replaced_css_font_paints_the_same_canvas_pixels_as_an_explicit_font() {
    check(
        r#"
        const reference=document.createElement('canvas');
        c.width=reference.width=420;c.height=reference.height=100;
        s.font='10px Arial';s.fontSize='60px';s.font='24px Arial';
        const actual=c.getContext('2d'),expected=reference.getContext('2d');
        actual.font='2em Arial';expected.font='48px Arial';
        check(actual.font===expected.font,'relative font after replacement');
        for(const context of [actual,expected]) {
            context.fillStyle='#183153';context.fillText('Hello, Zoom!',12,64);
        }
        const pixels=actual.getImageData(0,0,420,100).data;
        const referencePixels=expected.getImageData(0,0,420,100).data;
        check(pixels.some(v=>v!==0),'painted text');
        check(pixels.every((v,i)=>v===referencePixels[i]),'matching painted pixels');
        document.body.style.font='24px Arial';
        s.cssText='--face:italic 10px Arial; font:var(--face) !important';
        s.removeProperty('font-size');actual.clearRect(0,0,420,100);actual.font='2em Arial';
        actual.fillText('Hello, Zoom!',12,64);
        check(actual.font==='48px Arial','removed pending size resolves canvas inheritance');
        const refreshedReference=expected.getImageData(0,0,420,100).data;
        check(actual.getImageData(0,0,420,100).data.every((v,i)=>v===refreshedReference[i]),'pending font removal paints inherited pixels');
    "#,
    );
}

#[test]
fn font_variants_expand_normalize_and_reject_conflicting_values() {
    check(
        r#"
        s.font='20px Arial';s.fontVariant='SMALL-CAPS tabular-nums no-common-ligatures';
        check(s.fontVariant==='no-common-ligatures small-caps tabular-nums','variant order');
        check(s.fontVariantLigatures==='no-common-ligatures' && s.fontVariantCaps==='small-caps' && s.fontVariantNumeric==='tabular-nums','variant expansion');
        const computed=getComputedStyle(c);
        check(computed.fontVariantCaps==='small-caps' && computed.fontVariantNumeric==='tabular-nums' && computed.fontSize==='20px','computed variants');
        const before=s.cssText;
        for(const value of ['small-caps all-small-caps','tabular-nums proportional-nums','normal small-caps','none small-caps','bad']) {
            s.fontVariant=value;check(s.cssText===before,'invalid variant '+value);
        }
        for(const key of ['ligatures','caps','numeric','east-asian','alternates','position','emoji']) {
            s.setProperty('font-variant-'+key,'invalid');check(s.cssText===before,'invalid variant longhand '+key);
        }
        s.fontVariantNumeric='small-caps';check(s.cssText===before,'wrong longhand category');
        s.fontVariantAlternates='STYLISTIC(Foo)';
        check(s.fontVariantAlternates==='stylistic(Foo)' && getComputedStyle(c).fontVariantAlternates==='stylistic(Foo)','function normalization preserves identifier');
        s.fontVariant='normal';check(s.font==='20px Arial','reset restores shorthand');
        s.fontVariantLigatures='none';check(s.fontVariant==='none','none ligatures');
        s.fontVariantCaps='small-caps';
        check(s.fontVariant==='' && getComputedStyle(c).fontVariant==='','unrepresentable variant');
        check(getComputedStyle(c).fontVariantCaps==='small-caps' && getComputedStyle(c).fontVariantLigatures==='none','unrepresentable variant retains components');
        s.font='24px Arial';check(s.fontVariant==='normal' && getComputedStyle(c).fontVariantNumeric==='normal','font resets variants');
    "#,
    );
}

#[test]
fn font_defaults_remain_independent_across_elements_and_cache_eviction() {
    check(
        r#"
        const elements=Array.from({length:32},()=>document.createElement('div'));
        for(let i=0;i<elements.length;i++) {
            elements[i].style.font=(16+i)+'px Arial';
            check(elements[i].style.fontStyle==='normal' && elements[i].style.fontKerning==='auto' && elements[i].style.fontSizeAdjust==='none','initial components');
        }
        elements[0].style.fontStyle='italic';elements[0].style.fontKerning='none';
        for(let i=1;i<elements.length;i++) {
            check(elements[i].style.fontStyle==='normal' && elements[i].style.fontKerning==='auto','independent defaults');
            check(elements[i].style.fontSize===(16+i)+'px','independent parsed sizes');
        }
        s.font='16px Arial';check(s.fontStyle==='normal' && s.fontKerning==='auto','reparsed defaults');
        elements[0].style.font='16px Arial';
        check(elements[0].style.fontStyle==='normal' && elements[0].style.fontKerning==='auto','cached defaults');
        s.cssText='/* property */ font:20px Arial';check(s.fontSize==='20px','commented property name');
    "#,
    );
}

#[test]
fn pending_font_longhands_retain_source_through_overrides_removal_and_cloning() {
    check(
        r#"
        document.body.style.font='bold 40px Arial';
        s.cssText='--face:italic 22px Arial;color:red';s.setProperty('font','var(--face)','important');
        s.fontSize='30px';
        check(s.font==='' && s.getPropertyPriority('font')==='','partial priority');
        check(s.fontStyle==='' && s.getPropertyPriority('font-style')==='important','pending longhand');
        check(s.cssText.includes('font-style:  !important;') && !s.cssText.includes('font: var('),'pending serialization');
        check(getComputedStyle(c).fontSize==='30px' && getComputedStyle(c).fontStyle==='italic','override retains other components');
        s.removeProperty('font-size');
        check(s.fontSize==='' && getComputedStyle(c).fontSize==='40px','removed component inherits');
        s.setProperty('--face','oblique 26px monospace');s.fontSize='18px';
        check(getComputedStyle(c).fontStyle==='oblique' && getComputedStyle(c).fontFamily==='monospace','dynamic variable');
        c.setAttribute('style',c.getAttribute('style'));
        check(getComputedStyle(c).fontStyle==='oblique','identical attribute preserves declaration state');
        for(const clone of [c.cloneNode(),document.importNode(c,false)]) {
            document.body.appendChild(clone);
            check(clone.style.cssText===s.cssText && clone.style.fontStyle==='','cloned declaration readback');
            check(getComputedStyle(clone).fontStyle==='oblique' && getComputedStyle(clone).fontSize==='18px','cloned declaration computation');
            clone.style.fontStyle='normal';check(getComputedStyle(c).fontStyle==='oblique','clone independence');
            clone.remove();
        }
        s.cssText=s.cssText;
        check(s.fontStyle==='' && getComputedStyle(c).fontStyle==='normal' && getComputedStyle(c).fontWeight==='700','cssText reparses pending serialization');
        check(s.fontSize==='18px' && s.color==='red','reparse retains explicit declarations');
    "#,
    );
}

#[test]
fn system_fonts_normalize_and_keep_unmodified_components() {
    check(
        r#"
        document.body.style.font='bold 40px Arial';document.body.style.fontVariantCaps='all-small-caps';
        for(const name of ['caption','icon','menu','message-box','small-caption','status-bar']) {
            s.font=name.toUpperCase();check(s.font===name && s.fontSize==='' && s.fontVariant==='normal','system spelling '+name);
        }
        s.font='m\\65 nu';check(s.font==='menu' && getComputedStyle(c).fontSize==='16px','escaped system name');
        s.setProperty('font','MENU','important');s.fontSize='30px';
        check(s.font==='' && s.fontVariant==='normal' && s.fontVariantCaps==='','system longhand readback');
        check(s.cssText.includes('font-variant: normal !important;'),'system variant serialization');
        check(getComputedStyle(c).fontSize==='30px' && getComputedStyle(c).fontWeight==='400','system partial computation');
        s.removeProperty('font-variant');
        check(s.fontVariant==='' && getComputedStyle(c).fontVariantCaps==='all-small-caps','remove system variants');
        s.removeProperty('font');check(getComputedStyle(c).fontSize==='40px' && s.length===0,'remove remaining system components');
    "#,
    );
}

#[test]
fn pending_font_variants_keep_independent_priority_and_removed_components() {
    check(
        r#"
        document.body.style.fontVariantNumeric='lining-nums';
        s.cssText='--variant:small-caps tabular-nums; font-variant:var(--variant) !important';
        check(s.fontVariant==='var(--variant)' && s.length===8,'pending variant readback');
        check(s.fontVariantCaps==='' && s.getPropertyPriority('font-variant-caps')==='important','pending variant priority');
        s.fontVariantCaps='all-small-caps';
        check(s.fontVariant==='' && s.getPropertyPriority('font-variant')==='','partial variant priority');
        check(getComputedStyle(c).fontVariantCaps==='all-small-caps' && getComputedStyle(c).fontVariantNumeric==='tabular-nums','partial variant computation');
        s.removeProperty('font-variant-numeric');
        check(s.fontVariantNumeric==='' && getComputedStyle(c).fontVariantNumeric==='lining-nums','removed variant inherits');
        s.font='';check(s.length===1 && s.getPropertyValue('--variant')==='small-caps tabular-nums','font removal clears pending variants');
    "#,
    );
}

#[test]
fn unterminated_font_functions_keep_source_spelling_and_compute_at_eof() {
    check(
        r#"
        s.setProperty('--face','italic 22px Arial');s.setProperty('font','var(--face','important');
        check(s.font==='var(--face' && getComputedStyle(c).fontSize==='22px','EOF function');
        s.color='red';check(s.color==='red' && getComputedStyle(c).fontSize==='22px','unrelated write after EOF function');
        s.fontSize='30px';check(getComputedStyle(c).fontSize==='30px' && getComputedStyle(c).fontStyle==='italic','partial EOF override');
        s.font='var(--missing, 20px "a(var(--unused)")';
        check(getComputedStyle(c).fontSize==='20px' && getComputedStyle(c).fontFamily.includes('var(--unused)'),'quoted fallback parentheses');
        s.font='var(--missing, 24px "abc';check(getComputedStyle(c).fontSize==='24px','EOF string in fallback');
    "#,
    );
}

#[test]
fn invalid_pending_fonts_use_inherited_values_instead_of_earlier_rules() {
    check(
        r#"
        document.body.style.font='bold 40px Arial';
        const sheet=document.createElement('style');sheet.textContent='canvas { font:italic 10px monospace; font-variant:small-caps }';document.head.appendChild(sheet);
        s.font='var(--missing)';
        check(getComputedStyle(c).fontSize==='40px' && getComputedStyle(c).fontStyle==='normal','missing font variable invalidates declaration');
        s.setProperty('--missing','not-a-font');check(getComputedStyle(c).fontSize==='40px','invalid substituted font');
        s.fontSize='30px';check(getComputedStyle(c).fontSize==='30px' && getComputedStyle(c).fontStyle==='normal','invalid pending components after override');
        s.cssText='font-variant:var(--missing)';
        check(getComputedStyle(c).fontVariantCaps==='normal','invalid variant inherits');
    "#,
    );
}

#[test]
fn pending_font_serialization_order_and_attribute_mutations_match_cssom() {
    check(
        r#"
        document.body.style.font='40px Arial';
        s.cssText='--face:italic 22px Arial; font-size:30px !important; font:var(--face)';
        check(s[s.length-1]==='font-size' && s.getPropertyPriority('font-size')==='important','parsed priority order');
        s.setProperty('font','var(--face)','important');
        s.fontVariant='small-caps';
        check(s.item(2)==='font-variant-ligatures' && s.item(3)==='font-variant-caps','variant replacement keeps declaration positions');
        check(s.cssText.indexOf('font-variant: small-caps;')<s.cssText.indexOf('font-weight:'),'variant serialization position');
        const observer=new MutationObserver(()=>{});observer.observe(c,{attributes:true,attributeOldValue:true});
        const before=c.getAttribute('style');s.fontSize='30px';
        const records=observer.takeRecords();observer.disconnect();
        check(records.length===1 && records[0].attributeName==='style' && records[0].oldValue===before,'style mutation record');
        check(getComputedStyle(c).fontStyle==='italic','pending state before replacement');
        c.setAttribute('style',c.getAttribute('style')+' ');
        check(getComputedStyle(c).fontStyle==='normal' && getComputedStyle(c).fontSize==='30px','changed attribute reparses declarations');
        c.removeAttribute('style');check(s.length===0 && getComputedStyle(c).fontSize==='40px','attribute removal clears pending state');
        const units=String.fromCharCode(0xd800);s.setProperty('--units',units);
        check(s.getPropertyValue('--units')===units && c.getAttribute('style').includes(units),'CSSOM writes preserve DOMString units');
    "#,
    );
}

#[test]
fn escaped_variable_names_functions_and_open_comments_preserve_font_readback() {
    check(
        r#"
        s.setProperty('--face','italic 22px Arial');
        for(const source of ['v\\61 r(--face)','var(--f\\61 ce)','VAR(--face)','var(/*name*/--face)']) {
            s.font=source;
            check(s.font===source,'authored spelling '+source);
            check(getComputedStyle(c).fontSize==='22px' && getComputedStyle(c).fontStyle==='italic','resolved '+source);
            s.fontSize='30px';check(getComputedStyle(c).fontStyle==='italic','partial escaped font '+source);
        }
        s.cssText='--f\\61 ce:24px Arial;font:var(--face)';
        check(s.getPropertyValue('--face')==='24px Arial' && getComputedStyle(c).fontSize==='24px','escaped declaration name');
        for(const [source,expected] of [['var(--face/*','var(--face'],['var(--face)/* unfinished','var(--face)']]) {
            s.font=source;check(s.font===expected,'open comment readback');
            check(getComputedStyle(c).fontSize==='24px','open comment computes');
        }
        s.setProperty('--variant','small-caps');s.fontVariant='var(--variant/*';
        check(s.fontVariant==='var(--variant' && getComputedStyle(c).fontVariantCaps==='small-caps','variant open comment');
        s.fontSize='var(--missing,26px)/*';
        check(s.fontSize==='var(--missing,26px)' && getComputedStyle(c).fontSize==='26px','longhand open comment');
        s.font='var(--missing,20px "/*literal")';
        check(s.font==='var(--missing,20px "/*literal")' && getComputedStyle(c).fontSize==='20px','quoted comment preserved');
    "#,
    );
}

#[test]
fn cyclic_custom_properties_use_external_fallbacks_and_recover_after_mutation() {
    check(
        r#"
        for(const declarations of ['--face:var(--face)','--face:var(--face,26px Arial)',
            '--face:var(--b,26px Arial);--b:var(--face,28px Arial)',
            '--a:var(--b);--b:var(--a) var(--face);--face:var(--b,13px Arial)']) {
            s.cssText=declarations+';font:var(--face,20px Arial)';
            check(getComputedStyle(c).fontSize==='20px','cyclic fallback '+declarations);
            check(getComputedStyle(c).getPropertyValue('--face')==='','cycle computes invalid');
            s.setProperty('--face','24px Arial');check(getComputedStyle(c).fontSize==='24px','cycle recovers');
        }
        s.cssText='--a:var(--b);--b:var(--a) var(--missing,var(--face));--face:var(--b,13px Arial);font:var(--face)';
        check(getComputedStyle(c).fontSize==='13px','fallback in an already-invalid value is unused');
        s.cssText='--bad:var(--bad);--face:var(--bad,24px Arial);font:var(--face)';
        check(getComputedStyle(c).fontSize==='24px','noncyclic consumer uses fallback');
        s.cssText='--ok:22px Arial;--face:var(--ok,var(--face));font:var(--face,20px Arial)';
        check(getComputedStyle(c).fontSize==='22px','unused fallback does not create cycle');
        s.cssText='--face:22px "var(--face)";font:var(--face)';
        check(getComputedStyle(c).fontSize==='22px' && getComputedStyle(c).fontFamily==='"var(--face)"','quoted variable text');
    "#,
    );
}

#[test]
fn custom_font_values_compute_before_inheritance_and_distinguish_empty_from_invalid() {
    check(
        r#"
        document.body.style.cssText='font:40px Arial;--size:22px;--face:var(--size) Arial;--tone:red';
        s.cssText='--size:30px;font:var(--face)';
        check(getComputedStyle(c).fontSize==='22px','inherited value already substituted');
        check(getComputedStyle(c).getPropertyValue('--face')==='22px Arial','computed custom readback');
        s.setProperty('--face','initial');check(getComputedStyle(c).getPropertyValue('--face')==='','initial hides inherited value');
        s.font='var(--face,20px Arial)';check(getComputedStyle(c).fontSize==='20px','invalid value uses fallback');
        s.setProperty('--face','inherit');check(getComputedStyle(c).fontSize==='22px','explicit inheritance');
        s.setProperty('--face','unset');check(getComputedStyle(c).fontSize==='22px','unset inherits');
        s.cssText='--empty:;font:var(--face,20px Arial)';
        for(const keyword of ['initial','inherit','unset']) {
            s.setProperty('--face','var(--empty) '+keyword);
            check(getComputedStyle(c).fontSize===(keyword==='initial'?'20px':'22px'),'keyword after substitution '+keyword);
        }
        s.cssText='--face:;font:var(--face,20px Arial)';check(getComputedStyle(c).fontSize==='40px','empty value does not use fallback');
        s.cssText='--face:var(--face);font:var(--face,20px Arial)';
        const child=document.createElement('span');c.appendChild(child);child.style.font='var(--face,26px Arial)';
        check(getComputedStyle(child).fontSize==='26px','invalid override masks ancestor in descendants');
        s.removeProperty('--face');check(getComputedStyle(child).fontSize==='22px','removal restores inherited value');
    "#,
    );
}

#[test]
fn font_variables_resolve_long_chains_many_occurrences_and_nested_fallbacks() {
    check(
        r#"
        for(let i=0;i<40;i++)s.setProperty('--f'+i,i===39?'24px Arial':'var(--f'+(i+1)+')');
        s.font='var(--f0)';check(getComputedStyle(c).fontSize==='24px','long dependency chain');
        s.setProperty('--size','2px');s.font='calc('+Array(12).fill('var(--size)').join(' + ')+') Arial';
        check(getComputedStyle(c).fontSize==='24px','many variable occurrences');
        s.font='var(--a,var(--b,var(--c,26px Arial)))';check(getComputedStyle(c).fontSize==='26px','nested fallback');
        s.setProperty('--variant','small-caps tabular-nums');s.fontVariant='v\\61 r(--variant)';
        check(getComputedStyle(c).fontVariantCaps==='small-caps' && getComputedStyle(c).fontVariantNumeric==='tabular-nums','variant escaped substitution');
        s.setProperty('--variant','var(--variant)');s.fontVariant='var(--variant,all-small-caps)';
        check(getComputedStyle(c).fontVariantCaps==='all-small-caps','variant cycle fallback');
    "#,
    );
}

#[test]
fn variable_substitution_preserves_token_boundaries_and_canvas_inheritance() {
    check(
        r#"
        document.body.style.font='40px Arial';
        s.cssText='--n:22;font:var(--n)px Arial';
        check(getComputedStyle(c).fontSize==='40px','substitution cannot construct a dimension');
        s.cssText='--n:Arial;font:22px var(--n)Sans';
        check(getComputedStyle(c).fontFamily==='"Arial Sans"','adjacent identifiers stay separate');
        s.cssText='--n:22;--face:var(--n)px Arial;font:var(--face,20px Arial)';
        check(getComputedStyle(c).fontSize==='40px','nested substitution preserves token boundaries');
        s.cssText='--face:var(--face);font:var(--face,24px Arial)';
        const ctx=c.getContext('2d');ctx.font='2em Arial';
        check(ctx.font==='48px Arial','canvas observes cyclic fallback');
        s.setProperty('--face','30px Arial');ctx.font='2em Arial';
        check(ctx.font==='60px Arial','canvas observes recovered variable');
        const reference=document.createElement('canvas');reference.width=c.width;reference.height=c.height;
        const expected=reference.getContext('2d');expected.font='60px Arial';
        ctx.fillText('Zoom',4,72);expected.fillText('Zoom',4,72);
        const actualPixels=ctx.getImageData(0,0,c.width,c.height).data;
        const expectedPixels=expected.getImageData(0,0,c.width,c.height).data;
        check(actualPixels.some(v=>v!==0) && actualPixels.every((v,i)=>v===expectedPixels[i]),'recovered font paints matching pixels');
    "#,
    );
}
