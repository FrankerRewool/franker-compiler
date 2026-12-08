; RUN: inline,globaldce,dce
; G5 (docs/COMPAT_AUDIT.md §24): `noinline` keeps a call to the smallest
; static function (and the function); `alwaysinline` inlines a function
; far above the size limit; a weak definition is never inlined (another
; object's definition may replace it, §22); the same large function
; without the attribute stays a call.
; CHECK: func local noinline @tiny(i32) -> i32 {
; CHECK: func export alwaysinline @big(i32) -> i32 {
; CHECK: func export weak @wk(i32) -> i32 {
; CHECK: func export @f(i32) -> i32 {
; CHECK-NEXT: bb0(v0: i32):
; CHECK-NEXT: call.i32 @tiny(v0)
; CHECK-NOT: call.i32 @big(
; CHECK: call.i32 @wk(
; CHECK: call.i32 @big_plain(
; CHECK: ret
; CHECK: func export @g(i32) -> i32 {
; CHECK-NOT: call.i32 @big(
; CHECK: ret
module "t"

func local noinline @tiny(i32) -> i32 {
bb0(v0: i32):
  ret v0
}

func export alwaysinline @big(i32) -> i32 {
bb0(v0: i32):
  v1 = add.i32 v0, v0
  v2 = add.i32 v1, v0
  v3 = add.i32 v2, v0
  v4 = add.i32 v3, v0
  v5 = add.i32 v4, v0
  v6 = add.i32 v5, v0
  v7 = add.i32 v6, v0
  v8 = add.i32 v7, v0
  v9 = add.i32 v8, v0
  v10 = add.i32 v9, v0
  v11 = add.i32 v10, v0
  v12 = add.i32 v11, v0
  v13 = add.i32 v12, v0
  v14 = add.i32 v13, v0
  v15 = add.i32 v14, v0
  v16 = add.i32 v15, v0
  v17 = add.i32 v16, v0
  v18 = add.i32 v17, v0
  v19 = add.i32 v18, v0
  v20 = add.i32 v19, v0
  v21 = add.i32 v20, v0
  v22 = add.i32 v21, v0
  v23 = add.i32 v22, v0
  v24 = add.i32 v23, v0
  v25 = add.i32 v24, v0
  v26 = add.i32 v25, v0
  v27 = add.i32 v26, v0
  v28 = add.i32 v27, v0
  v29 = add.i32 v28, v0
  v30 = add.i32 v29, v0
  v31 = add.i32 v30, v0
  v32 = add.i32 v31, v0
  v33 = add.i32 v32, v0
  v34 = add.i32 v33, v0
  v35 = add.i32 v34, v0
  v36 = add.i32 v35, v0
  v37 = add.i32 v36, v0
  v38 = add.i32 v37, v0
  v39 = add.i32 v38, v0
  v40 = add.i32 v39, v0
  v41 = add.i32 v40, v0
  v42 = add.i32 v41, v0
  v43 = add.i32 v42, v0
  v44 = add.i32 v43, v0
  v45 = add.i32 v44, v0
  v46 = add.i32 v45, v0
  v47 = add.i32 v46, v0
  v48 = add.i32 v47, v0
  v49 = add.i32 v48, v0
  v50 = add.i32 v49, v0
  v51 = add.i32 v50, v0
  v52 = add.i32 v51, v0
  v53 = add.i32 v52, v0
  v54 = add.i32 v53, v0
  v55 = add.i32 v54, v0
  v56 = add.i32 v55, v0
  v57 = add.i32 v56, v0
  v58 = add.i32 v57, v0
  v59 = add.i32 v58, v0
  v60 = add.i32 v59, v0
  v61 = add.i32 v60, v0
  v62 = add.i32 v61, v0
  v63 = add.i32 v62, v0
  v64 = add.i32 v63, v0
  v65 = add.i32 v64, v0
  v66 = add.i32 v65, v0
  v67 = add.i32 v66, v0
  v68 = add.i32 v67, v0
  v69 = add.i32 v68, v0
  v70 = add.i32 v69, v0
  v71 = add.i32 v70, v0
  v72 = add.i32 v71, v0
  v73 = add.i32 v72, v0
  v74 = add.i32 v73, v0
  v75 = add.i32 v74, v0
  v76 = add.i32 v75, v0
  v77 = add.i32 v76, v0
  v78 = add.i32 v77, v0
  v79 = add.i32 v78, v0
  v80 = add.i32 v79, v0
  v81 = add.i32 v80, v0
  v82 = add.i32 v81, v0
  v83 = add.i32 v82, v0
  v84 = add.i32 v83, v0
  v85 = add.i32 v84, v0
  v86 = add.i32 v85, v0
  v87 = add.i32 v86, v0
  v88 = add.i32 v87, v0
  v89 = add.i32 v88, v0
  v90 = add.i32 v89, v0
  v91 = add.i32 v90, v0
  v92 = add.i32 v91, v0
  v93 = add.i32 v92, v0
  v94 = add.i32 v93, v0
  v95 = add.i32 v94, v0
  v96 = add.i32 v95, v0
  v97 = add.i32 v96, v0
  v98 = add.i32 v97, v0
  v99 = add.i32 v98, v0
  v100 = add.i32 v99, v0
  v101 = add.i32 v100, v0
  v102 = add.i32 v101, v0
  v103 = add.i32 v102, v0
  v104 = add.i32 v103, v0
  v105 = add.i32 v104, v0
  v106 = add.i32 v105, v0
  v107 = add.i32 v106, v0
  v108 = add.i32 v107, v0
  v109 = add.i32 v108, v0
  v110 = add.i32 v109, v0
  v111 = add.i32 v110, v0
  v112 = add.i32 v111, v0
  v113 = add.i32 v112, v0
  v114 = add.i32 v113, v0
  v115 = add.i32 v114, v0
  v116 = add.i32 v115, v0
  v117 = add.i32 v116, v0
  v118 = add.i32 v117, v0
  v119 = add.i32 v118, v0
  v120 = add.i32 v119, v0
  ret v120
}

func export @big_plain(i32) -> i32 {
bb0(v0: i32):
  v1 = add.i32 v0, v0
  v2 = add.i32 v1, v0
  v3 = add.i32 v2, v0
  v4 = add.i32 v3, v0
  v5 = add.i32 v4, v0
  v6 = add.i32 v5, v0
  v7 = add.i32 v6, v0
  v8 = add.i32 v7, v0
  v9 = add.i32 v8, v0
  v10 = add.i32 v9, v0
  v11 = add.i32 v10, v0
  v12 = add.i32 v11, v0
  v13 = add.i32 v12, v0
  v14 = add.i32 v13, v0
  v15 = add.i32 v14, v0
  v16 = add.i32 v15, v0
  v17 = add.i32 v16, v0
  v18 = add.i32 v17, v0
  v19 = add.i32 v18, v0
  v20 = add.i32 v19, v0
  v21 = add.i32 v20, v0
  v22 = add.i32 v21, v0
  v23 = add.i32 v22, v0
  v24 = add.i32 v23, v0
  v25 = add.i32 v24, v0
  v26 = add.i32 v25, v0
  v27 = add.i32 v26, v0
  v28 = add.i32 v27, v0
  v29 = add.i32 v28, v0
  v30 = add.i32 v29, v0
  v31 = add.i32 v30, v0
  v32 = add.i32 v31, v0
  v33 = add.i32 v32, v0
  v34 = add.i32 v33, v0
  v35 = add.i32 v34, v0
  v36 = add.i32 v35, v0
  v37 = add.i32 v36, v0
  v38 = add.i32 v37, v0
  v39 = add.i32 v38, v0
  v40 = add.i32 v39, v0
  v41 = add.i32 v40, v0
  v42 = add.i32 v41, v0
  v43 = add.i32 v42, v0
  v44 = add.i32 v43, v0
  v45 = add.i32 v44, v0
  v46 = add.i32 v45, v0
  v47 = add.i32 v46, v0
  v48 = add.i32 v47, v0
  v49 = add.i32 v48, v0
  v50 = add.i32 v49, v0
  v51 = add.i32 v50, v0
  v52 = add.i32 v51, v0
  v53 = add.i32 v52, v0
  v54 = add.i32 v53, v0
  v55 = add.i32 v54, v0
  v56 = add.i32 v55, v0
  v57 = add.i32 v56, v0
  v58 = add.i32 v57, v0
  v59 = add.i32 v58, v0
  v60 = add.i32 v59, v0
  v61 = add.i32 v60, v0
  v62 = add.i32 v61, v0
  v63 = add.i32 v62, v0
  v64 = add.i32 v63, v0
  v65 = add.i32 v64, v0
  v66 = add.i32 v65, v0
  v67 = add.i32 v66, v0
  v68 = add.i32 v67, v0
  v69 = add.i32 v68, v0
  v70 = add.i32 v69, v0
  v71 = add.i32 v70, v0
  v72 = add.i32 v71, v0
  v73 = add.i32 v72, v0
  v74 = add.i32 v73, v0
  v75 = add.i32 v74, v0
  v76 = add.i32 v75, v0
  v77 = add.i32 v76, v0
  v78 = add.i32 v77, v0
  v79 = add.i32 v78, v0
  v80 = add.i32 v79, v0
  v81 = add.i32 v80, v0
  v82 = add.i32 v81, v0
  v83 = add.i32 v82, v0
  v84 = add.i32 v83, v0
  v85 = add.i32 v84, v0
  v86 = add.i32 v85, v0
  v87 = add.i32 v86, v0
  v88 = add.i32 v87, v0
  v89 = add.i32 v88, v0
  v90 = add.i32 v89, v0
  v91 = add.i32 v90, v0
  v92 = add.i32 v91, v0
  v93 = add.i32 v92, v0
  v94 = add.i32 v93, v0
  v95 = add.i32 v94, v0
  v96 = add.i32 v95, v0
  v97 = add.i32 v96, v0
  v98 = add.i32 v97, v0
  v99 = add.i32 v98, v0
  v100 = add.i32 v99, v0
  v101 = add.i32 v100, v0
  v102 = add.i32 v101, v0
  v103 = add.i32 v102, v0
  v104 = add.i32 v103, v0
  v105 = add.i32 v104, v0
  v106 = add.i32 v105, v0
  v107 = add.i32 v106, v0
  v108 = add.i32 v107, v0
  v109 = add.i32 v108, v0
  v110 = add.i32 v109, v0
  v111 = add.i32 v110, v0
  v112 = add.i32 v111, v0
  v113 = add.i32 v112, v0
  v114 = add.i32 v113, v0
  v115 = add.i32 v114, v0
  v116 = add.i32 v115, v0
  v117 = add.i32 v116, v0
  v118 = add.i32 v117, v0
  v119 = add.i32 v118, v0
  v120 = add.i32 v119, v0
  ret v120
}

func export weak @wk(i32) -> i32 {
bb0(v0: i32):
  ret v0
}

func export @f(i32) -> i32 {
bb0(v0: i32):
  v1 = call.i32 @tiny(v0)
  v2 = call.i32 @big(v1)
  v3 = call.i32 @wk(v2)
  v4 = call.i32 @big_plain(v3)
  ret v4
}

func export @g(i32) -> i32 {
bb0(v0: i32):
  v1 = call.i32 @big(v0)
  v2 = call.i32 @big_plain(v1)
  ret v2
}
