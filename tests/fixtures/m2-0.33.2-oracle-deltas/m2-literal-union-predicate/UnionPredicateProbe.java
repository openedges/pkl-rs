import java.util.*;
import org.pkl.core.runtime.VmType;
public final class UnionPredicateProbe {
  record Recipe(boolean optimized, int defaultIndex, List<String> literals) {}
  static final Map<String,Recipe> types = new LinkedHashMap<>();
  static final String[][] pairs = {
    {"optimized-reordered","s_ab","s_ba"},
    {"optimized-duplicates","s_ab","s_dup"},
    {"optimized-duplicates-reverse","s_dup","s_ab"},
    {"optimized-no-vs-default","s_ab","s_d0"},
    {"optimized-different-defaults","s_d0","s_d1"},
    {"optimized-vs-general","s_ab","g_ab"},
    {"general-vs-optimized","g_ab","s_ab"},
    {"general-reordered","g_ab","g_ba"},
    {"general-duplicates","g_ab","g_dup"},
    {"general-no-vs-default","g_ab","g_d0"},
    {"general-different-defaults","g_d0","g_d1"},
    {"optimized-different-set","s_ab","s_ac"},
    {"general-different-child","g_ab","g_ac"},
    {"optimized-unpaired-reordered","s_hl","s_lh"},
    {"unpaired-optimized-vs-general","s_hl","g_hl"},
    {"unpaired-general-vs-optimized","g_hl","s_hl"}
  };
  static void recipe(String name,boolean optimized,int def,String...values) { types.put(name,new Recipe(optimized,def,List.of(values))); }
  static VmType type(String name) {
    var r=types.get(name);
    return r.optimized()
        ? new VmType.UnionType(r.defaultIndex(),r.literals().toArray(String[]::new))
        : new VmType.UnionType(r.defaultIndex(),r.literals().stream().map(VmType.StringLiteralType::new).toArray(VmType[]::new));
  }
  public static void main(String[] args) {
    recipe("s_ab",true,-1,"a","b");recipe("s_ba",true,-1,"b","a");recipe("s_dup",true,-1,"a","b","a");
    recipe("s_d0",true,0,"a","b");recipe("s_d1",true,1,"a","b");recipe("s_ac",true,-1,"a","c");
    recipe("g_ab",false,-1,"a","b");recipe("g_ba",false,-1,"b","a");recipe("g_dup",false,-1,"a","b","a");
    recipe("g_d0",false,0,"a","b");recipe("g_d1",false,1,"a","b");recipe("g_ac",false,-1,"a","c");
    recipe("s_hl",true,-1,"\ud83d","\udc00");recipe("s_lh",true,-1,"\udc00","\ud83d");recipe("g_hl",false,-1,"\ud83d","\udc00");
    for(var pair:pairs) {
      System.out.println(pair[0]+"\t"+type(pair[1]).equals(type(pair[2])));
    }
  }
}
