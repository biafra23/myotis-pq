# Builds the self-contained phone page out/index.html from page/template.html, js/core.js,
# the two wasm-opt'd modules and the benchmark proofs (all embedded as base64).
# Usage: python3 page/build.py "<host description for the 'proved on' line>"
import base64, json, sys, datetime, os
H = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
O = os.path.join(H, 'out')
b64 = lambda p: base64.b64encode(open(p, 'rb').read()).decode()
commit = '59d879e6acdcfd9c000f0a36a2bf18e453482fb4'
core = open(f'{H}/js/core.js').read().replace("if (typeof module !== 'undefined') module.exports = { benchProof, benchInstance, negativeOn };", '')
proofs = [dict(name=f'512 sigs · 1/{2**r}', claims='xmss512', b64=b64(f'{O}/proofs/xmss512_r{r}.proof')) for r in (1, 2, 3, 4)]
proofs.append(dict(name='2→1 recursion', claims='xmss1300', b64=b64(f'{O}/proofs/rec2to1_r1.proof')))
claims = {'xmss512': b64(f'{O}/proofs/xmss512_r2.claims'), 'xmss1300': b64(f'{O}/proofs/rec2to1_r1.claims')}
data = dict(wasm=dict(plain=b64(f'{O}/build/verifier.opt.wasm'), simd=b64(f'{O}/build/verifier-simd.opt.wasm')), proofs=proofs, claims=claims)
t = open(f'{H}/page/template.html').read()
t = t.replace('__COMMIT__', commit[:12]).replace('__BUILT__', datetime.date.today().isoformat()).replace('__HOST__', sys.argv[1])
t = t.replace('__CORE__', core).replace('__DATA__', json.dumps(data))
open(f'{O}/index.html', 'w').write(t)
print(len(t))
