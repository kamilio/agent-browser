use agent_browser_page_runtime::{Limits, PageRuntime};
use std::time::Duration;

fn check(script: &str) {
    let mut page = PageRuntime::from_html(
        Limits {
            memory_bytes: 32 << 20,
            stack_bytes: 512 << 10,
            source_bytes: 1 << 20,
        },
        "<!doctype html><body><div id='parent'><canvas id='c'></canvas></div></body>",
        "https://styles.test/",
        None,
    )
    .unwrap();
    page.evaluate(&format!("const c=document.getElementById('c'),s=c.style,p=document.getElementById('parent');function check(v,m){{if(!v)throw Error(m)}};{script}"), "computed-values.js", Duration::from_secs(5)).unwrap();
}

#[test]
fn substituted_lengths_remain_separate_tokens_and_invalid_values_inherit() {
    check(
        r#"
        p.style.cssText='border-spacing:7px 9px;text-indent:11px;color:orange';
        s.cssText='--a:23px;--b:59px;border-spacing:var(--a)var(--b)';
        check(getComputedStyle(c).borderSpacing==='23px 59px','adjacent substituted lengths');
        s.borderSpacing='var(--missing,var(--a)var(--b))';
        check(getComputedStyle(c).borderSpacing==='23px 59px','adjacent fallback lengths');
        s.cssText='--a:20;border-spacing:var(--a)px;text-indent:var(--a)%';
        check(getComputedStyle(c).borderSpacing==='7px 9px','split dimension inherits');
        check(getComputedStyle(c).textIndent==='11px','split percentage inherits');
        s.color='var(--missing) pink';check(getComputedStyle(c).color==='rgb(255, 165, 0)','invalid color inherits');
        s.setProperty('--a','4px');s.borderSpacing='var(--a)';s.textIndent='var(--a)';
        check(getComputedStyle(c).borderSpacing==='4px' && getComputedStyle(c).textIndent==='4px','variables recover');
    "#,
    );
}

#[test]
fn spacing_units_compute_after_font_size_and_before_inheritance() {
    check(
        r#"
        s.cssText='border-spacing:2em 1em;text-indent:-2em;font-size:30px';
        check(getComputedStyle(c).borderSpacing==='60px 30px','font-size order');
        check(getComputedStyle(c).textIndent==='-60px','negative indent');
        p.style.cssText='border-spacing:2em;text-indent:3em;font-size:20px';
        s.cssText='font-size:40px';
        check(getComputedStyle(c).borderSpacing==='40px' && getComputedStyle(c).textIndent==='60px','computed values inherit');
        s.cssText='border-spacing:72pt 1in;text-indent:10%';
        check(getComputedStyle(c).borderSpacing==='96px','absolute units and equal pair serialization');
        check(getComputedStyle(c).textIndent==='10%','percentage stays relative');
        s.borderSpacing='0 0';check(getComputedStyle(c).borderSpacing==='0px','unitless zero');
    "#,
    );
}

#[test]
fn invalid_variable_values_override_earlier_rules_but_invalid_literals_do_not() {
    check(
        r#"
        const sheet=document.createElement('style');sheet.textContent='#c {color:green;border-spacing:8px 9px;text-indent:6px}';document.head.appendChild(sheet);
        p.style.cssText='color:orange;border-spacing:17px 19px;text-indent:21px';
        c.setAttribute('style','color:not-a-color;border-spacing:bad;text-indent:bad');
        check(getComputedStyle(c).color==='rgb(0, 128, 0)','invalid literal color ignored');
        check(getComputedStyle(c).borderSpacing==='8px 9px' && getComputedStyle(c).textIndent==='6px','invalid literal lengths ignored');
        s.cssText='--bad:bad;color:var(--bad);border-spacing:var(--bad);text-indent:var(--bad)';
        check(getComputedStyle(c).color==='rgb(255, 165, 0)','invalid substituted color overrides rule');
        check(getComputedStyle(c).borderSpacing==='17px 19px' && getComputedStyle(c).textIndent==='21px','invalid substituted lengths override rule');
        s.cssText='color:initial;border-spacing:initial;text-indent:initial';
        check(getComputedStyle(c).color==='rgb(0, 0, 0)' && getComputedStyle(c).borderSpacing==='0px' && getComputedStyle(c).textIndent==='0px','initial values');
        s.cssText='color:unset;border-spacing:unset;text-indent:unset';
        check(getComputedStyle(c).color==='rgb(255, 165, 0)' && getComputedStyle(c).borderSpacing==='17px 19px' && getComputedStyle(c).textIndent==='21px','unset values');
    "#,
    );
}

#[test]
fn computed_lengths_keep_math_comment_and_sign_rules() {
    check(
        r#"
        s.cssText='font-size:20px;border-spacing:calc(1em + 4px) calc(2 * 3px);text-indent:calc(2px - 1em)';
        check(getComputedStyle(c).borderSpacing==='24px 6px','dimension-aware math');
        check(getComputedStyle(c).textIndent==='-18px','signed math');
        s.borderSpacing='calc(2px - 1em)';check(getComputedStyle(c).borderSpacing==='0px','nonnegative computed spacing');
        s.borderSpacing='2px/**/3px';check(getComputedStyle(c).borderSpacing==='2px 3px','comment separates tokens');
        s.cssText='--bad:2/**/px;border-spacing:var(--bad)';
        check(getComputedStyle(c).borderSpacing==='0px','comment does not create dimension');
    "#,
    );
}

#[test]
fn computed_colors_share_control_parsing_and_paint_after_variable_changes() {
    check(
        r#"
        for(const [source,expected] of [['Canvas','rgb(255, 255, 255)'],['CanvasText','rgb(0, 0, 0)'],['rebeccapurple','rgb(102, 51, 153)'],['ORANGE','rgb(255, 165, 0)'],['#369','rgb(51, 102, 153)'],['hsl(120 100% 25%)','rgb(0, 128, 0)'],['rgb(10 20 30 / .5)','rgba(10, 20, 30, 0.5)']]) {
            s.color=source;check(getComputedStyle(c).color===expected,'computed color '+source);
        }
        p.style.color='orange';s.color='var(--missing)';
        const ctx=c.getContext('2d');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='255,165,0,255','inherited color paints');
        s.setProperty('--missing','rebeccapurple');ctx.fillStyle=getComputedStyle(c).color;ctx.fillRect(0,0,4,4);
        check(Array.from(ctx.getImageData(1,1,1,1).data).join(',')==='102,51,153,255','resolved color paints after mutation');
    "#,
    );
}
