-- | Domain lens: per-project concept analytics + critical-path traces,
-- | driven by <repo>/minard-domain.json. All logic lives in the FFI
-- | (API/Domain.js); this module adapts it to HTTPurple.
module API.Domain (getDomainSummary, getDomainDecl, getDomainOrientation) where

import Prelude

import Control.Promise (Promise, toAffE)
import Database.DuckDB (Database)
import Effect (Effect)
import Effect.Aff (Aff)
import HTTPurple (Response, ok')
import HTTPurple.Headers (ResponseHeaders, headers)

import API.Scope (CodeScope, moduleInScope, productionModule)

-- | The `String -> String` arguments are SQL predicates over a modules alias.
foreign import getDomainSummaryJson_ :: Database -> (String -> String) -> Effect (Promise String)
foreign import getDomainDeclJson_ :: Database -> (String -> String) -> String -> String -> Effect (Promise String)
foreign import getDomainOrientationJson_ :: Database -> (String -> String) -> Effect (Promise String)

jsonHeaders :: ResponseHeaders
jsonHeaders = headers
  { "Content-Type": "application/json"
  , "Access-Control-Allow-Origin": "*"
  }

-- | GET /api/v2/domain/summary — concepts and critical paths over the
-- | workspace modules in the code scope.
getDomainSummary :: Database -> CodeScope -> Aff Response
getDomainSummary db scope = do
  json <- toAffE (getDomainSummaryJson_ db (moduleInScope scope))
  ok' jsonHeaders json

-- | GET /api/v2/domain/decl?name=N[&module=M] — explorer node detail:
-- | declaration + children (fields/constructors) + callers + callees.
-- | Empty module string means "resolve by unique name". Callers are limited
-- | to the code scope.
getDomainDecl :: Database -> CodeScope -> String -> String -> Aff Response
getDomainDecl db scope moduleName declName = do
  json <- toAffE (getDomainDeclJson_ db (moduleInScope scope) moduleName declName)
  ok' jsonHeaders json

-- | GET /api/v2/domain/orientation — computed "what matters here":
-- | core modules, key interfaces, key types, periphery. It always ranks
-- | production code, whatever the requested scope.
getDomainOrientation :: Database -> Aff Response
getDomainOrientation db = do
  json <- toAffE (getDomainOrientationJson_ db productionModule)
  ok' jsonHeaders json
